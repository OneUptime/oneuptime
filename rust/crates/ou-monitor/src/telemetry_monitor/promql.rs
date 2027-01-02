//! One check of a Metrics monitor written in PromQL (Node's `PromQLMetricMonitor.ts`).
//!
//! The engine of the Prometheus API evaluates its expression, so a monitor judges what the same
//! expression shows on the PromQL page and in Grafana: at each minute of the monitor's window,
//! last at the time of the check. Every series of the answer is a series of the check, named by
//! its labels, and is judged on its own.
//!
//! One check carries only so many data points. The series of a larger answer are judged a part at
//! a time to begin with, and the check then carries those that something has to be done about.

use super::step_memory::StepMemory;
use super::TelemetryMonitorEvaluator;
use crate::criteria::{
    standing_of_each_series, AsyncJudgeContext, JudgedMonitor, LeftOut, NotJudged, SeriesStanding,
};
use crate::criteria_types::{NotReturned, NOT_RETURNED};
use crate::evaluator::EvaluationError;
use crate::grouping::compute_series_fingerprint;
use crate::infra_scoping::{non_empty_str, string_list};
use crate::packed_series::packed;
use crate::stored_check::has_more_than_is_kept;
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
/// The most data points one check carries: those of 12,000 series over five minutes, or of 1,000
/// over an hour.
const MAX_POINTS: usize = 60_000;
/// How long an answer may take: as long as the Prometheus API waits for one.
const TIMEOUT: Duration = Duration::from_secs(30);
const TOOK_TOO_LONG: &str = "The query took longer than 30 seconds. Shorten the time range, add \
                             label matchers, or aggregate fewer series.";
/// What the one query of the step is called. Its criteria name none.
const ALIAS: &str = "promql";
/// The label that holds the name of a series' metric.
const METRIC_NAME: &str = "__name__";

/// A step that is written in PromQL, and the monitor it is of.
#[derive(Debug, Clone, Copy)]
pub(super) struct PromqlStep<'a> {
    pub(super) project_id: Uuid,
    pub(super) monitor_id: Uuid,
    pub(super) monitor_type: &'a str,
    /// All the steps of the monitor, and with them its default status.
    pub(super) steps: &'a Value,
    pub(super) step: &'a Map<String, Value>,
    /// What the step reads: its expression, and the services it is narrowed to.
    pub(super) config: &'a Map<String, Value>,
}

impl TelemetryMonitorEvaluator {
    /// Evaluates the expression of a step over the window from `start` to `end`, the time of the
    /// check.
    pub(super) async fn evaluate_promql(
        &self,
        of: &PromqlStep<'_>,
        (start, end): (DateTime<Utc>, DateTime<Utc>),
        memory: &mut StepMemory,
    ) -> Result<Value, EvaluationError> {
        let written = non_empty_str(of.config.get("promQLQuery")).unwrap_or_default();
        let expression = expression_of(written)?;
        let services = string_list(of.config.get("telemetryServiceIds"));
        let times = evaluation_times(start.timestamp_millis(), end.timestamp_millis());
        let answer = self
            .promql
            .evaluate(of.project_id, &services, &expression, times);
        let answer = in_time(answer).await?;
        let points = answer.series.iter().map(|series| series.samples.len());
        let points = points.sum::<usize>().min(MAX_POINTS);
        let labels = answer.series.iter().flat_map(|series| &series.labels);
        let labels = labels.map(|(label, value)| (label.as_str(), value.as_str()));
        let count = answer.series.len().min(MAX_POINTS);
        memory.hold_answer((count, points), labels).await?;

        let answered = Answered {
            written,
            services: &services,
            start,
            end,
            origins: &answer.origins,
        };
        let mut series = named(&answer.series, &answer.not_returned);
        let left_out = if carried(&series) < series.len() {
            self.keep_what_matters(of, &answered, &mut series).await?
        } else {
            LeftOut::default()
        };
        let mut check = answered.check_of(&series);
        left_out.write_in(&mut check);
        Ok(Value::Object(check))
    }

    /// Judges all of `series`, a part of them at a time, and leaves of them what one check
    /// carries: first those that something is open for or that the monitor keeps its status for,
    /// then those that meet a criteria, then those that meet none, and the healthy ones last.
    async fn keep_what_matters(
        &self,
        of: &PromqlStep<'_>,
        answered: &Answered<'_>,
        series: &mut Vec<NamedSeries<'_>>,
    ) -> Result<LeftOut, EvaluationError> {
        let ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: of.monitor_type,
                now: answered.end,
            },
            project_id: of.project_id,
            monitor_id: of.monitor_id,
            probe_id: None,
            monitoring_interval: None,
            monitor_steps: of.steps,
            keep_response_content: false,
            series_reader: None,
            criteria_in_effect: None,
            receiving_coverage: None,
        };
        let mut standing = Vec::with_capacity(series.len());
        let mut rest = series.as_slice();
        while !rest.is_empty() {
            let (part, others) = rest.split_at(carried(rest).max(1));
            let check = Value::Object(answered.check_of(part));
            standing.extend(standing_of_each_series(&ctx, of.step, &check).await?);
            rest = others;
        }

        let ids = (of.project_id, of.monitor_id);
        let known = self.series_acted_on(ids, of.step).await?;
        let judged = Some(series.len());
        let mut ranked: Vec<(Rank, NamedSeries<'_>)> = std::mem::take(series)
            .into_iter()
            .zip(standing)
            .map(|(series, standing)| {
                let is_new = !known.contains(&series.fingerprint);
                (Rank { is_new, standing }, series)
            })
            .collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        let others = ranked.split_off(carried(ranked.iter().map(|(_, series)| series)));
        series.extend(ranked.into_iter().map(|(_, series)| series));

        let mut left_out = LeftOut {
            judged,
            ..LeftOut::default()
        };
        for (rank, series) in others {
            let matters = !rank.is_new || rank.standing == SeriesStanding::Failing;
            left_out.count += usize::from(matters);
            if !rank.is_new {
                left_out.open.push(series.fingerprint);
            }
        }
        Ok(left_out)
    }
}

/// How urgent a series is, the most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    /// Whether nothing is open for it, and the monitor does not keep its status for it.
    is_new: bool,
    standing: SeriesStanding,
}

/// How many of `series`, from the first on, one check carries.
fn carried<'s, 'a: 's>(series: impl IntoIterator<Item = &'s NamedSeries<'a>>) -> usize {
    let mut points = 0;
    let fits = |series: &&NamedSeries<'_>| {
        points += series.samples.len();
        points <= MAX_POINTS
    };
    series.into_iter().take_while(fits).count()
}

/// The answer to the expression of a step, as its checks tell of it.
struct Answered<'a> {
    written: &'a str,
    services: &'a [String],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    origins: &'a LabelOrigins,
}

impl Answered<'_> {
    /// The check that carries `series`.
    fn check_of(&self, series: &[NamedSeries<'_>]) -> Map<String, Value> {
        let breakdown = series.iter().map(|one| packed(one.as_result(self.origins)));
        let breakdown: Vec<Value> = breakdown.collect();
        // Each series is judged by its own data points. All of them together are for who looks at
        // the check, and nobody is shown all of one that has so many.
        let shown: &[NamedSeries<'_>] = if has_more_than_is_kept(&breakdown) {
            &[]
        } else {
            series
        };
        let points: Vec<Value> = shown.iter().flat_map(NamedSeries::points).collect();
        let written_down = json!({
            "queryConfigs": [{
                "id": ALIAS,
                "metricAliasData": { "metricVariable": ALIAS, "title": self.written },
                "metricQueryData": { "filterData": {} },
            }],
            "formulaConfigs": [],
        });
        let window = json!({
            "startValue": self.start.to_rfc3339(),
            "endValue": self.end.to_rfc3339(),
        });
        // The points are moved into the check, not copied once more.
        let entry = |key: &str, value: Value| (key.to_string(), value);
        let result = Map::from_iter([entry("data", Value::Array(points))]);
        let mut check = Map::from_iter([
            entry("metricViewConfig", written_down),
            entry("startAndEndDate", window),
            entry("metricResult", Value::Array(vec![Value::Object(result)])),
            entry("seriesBreakdown", Value::Array(breakdown)),
            entry("nativeUnitsByMetricName", json!({})),
            entry("evaluatedAt", json!(self.end.to_rfc3339())),
        ]);
        if !self.services.is_empty() {
            check.insert("queryServiceIds".to_string(), json!(self.services));
        }
        check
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
struct NamedSeries<'a> {
    labels: LabelMap,
    fingerprint: String,
    samples: &'a [SamplePoint],
    /// When the expression did not return it although its data was there, oldest first.
    not_returned: &'a [i64],
}

impl NamedSeries<'_> {
    fn points(&self) -> Vec<Value> {
        self.samples.iter().filter_map(point_of).collect()
    }

    fn as_result(&self, origins: &LabelOrigins) -> Value {
        let made_of = origins.attributes_of(&self.labels);
        let data = ("data".to_string(), Value::Array(self.points()));
        let mut result = Value::Object(Map::from_iter([data]));
        let last_ms = self.not_returned.last().copied();
        if let Some(last) = last_ms.and_then(DateTime::from_timestamp_millis) {
            result[NOT_RETURNED] = json!(NotReturned {
                last_at: last,
                times: self.not_returned.len(),
            });
        }
        json!({
            "fingerprint": self.fingerprint,
            "labels": self.labels,
            "aggregatedResults": [result],
            "labelAttributes": {
                "attributes": made_of.attributes,
                "notCarried": made_of.not_carried,
            },
        })
    }
}

/// The series of an answer, each named by its labels without the name of its metric, as
/// Prometheus names an alert. Those that only the names tell apart keep them. `not_returned` says
/// of each of them when the expression did not return it although its data was there.
fn named<'a>(series: &'a [EvalSeries], not_returned: &'a [Vec<i64>]) -> Vec<NamedSeries<'a>> {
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
        .enumerate()
        .map(|(place, (series, nameless))| {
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
                samples: &series.samples,
                not_returned: not_returned.get(place).map_or(&[], Vec::as_slice),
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
        let names: Vec<String> = named(&answer, &[])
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
        let whole = &named(&answer, &[])[3];
        assert_eq!(whole.fingerprint, "__all__");
    }

    #[test]
    fn a_value_that_is_no_number_is_left_out_and_an_infinite_one_is_judged() {
        let answer = [series(
            &[],
            &[1.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY],
        )];
        assert_eq!(
            json!(named(&answer, &[])[0].points()),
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
