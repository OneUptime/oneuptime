//! Works out PromQL expressions (Node's `PromQLEngine.ts`): the series of every selector are read
//! first ([`SeriesBySelector::read`]), and then the expression is worked out from them, a few
//! steps at a time ([`Evaluation`]), on a thread that serves nobody else ([`work_out`]).

mod functions;
mod limits;
mod load;
mod not_returned;
mod operators;
mod ranges;
mod selector;

pub(in crate::promql_loki) use limits::{work_out, SampleCount, WorkTime};
pub(in crate::promql_loki) use load::{each_selector, Look, SeriesBySelector};
pub(in crate::promql_loki) use selector::{
    labels_signature, requests_by_name, requests_by_pattern, LogStreamMap, RawSeries,
};
pub use selector::{EvalSeries, SamplePoint};

use std::collections::HashMap;

use super::*;
use functions::Call;
use not_returned::together;
use operators::Operator;
use ou_config::{TextRoom, TextTooLong};
use ranges::{count_passed, SubqueryAnswer};

/// Default Prometheus staleness lookback delta (5 minutes).
pub(in crate::promql_loki) const DEFAULT_PROMQL_LOOKBACK_MS: i64 = 5 * 60_000;
/// Default subquery step resolution (1 minute) when `[range:]` omits the step.
const DEFAULT_SUBQUERY_STEP_MS: i64 = 60_000;
/// How much text the labels a query makes may have together, in MB.
const MADE_LABELS_MB: usize = 64;
/// Fixed per-series heap structural overhead charged when distinct series are accumulated
/// in `count_values` or across subquery steps (BTreeMap/HashMap nodes + label map clone).
pub(in crate::promql_loki) const SERIES_STRUCTURAL_OVERHEAD_BYTES: usize = 768;
/// Maximum distinct series accumulated across a subquery's steps.
pub(super) const MAX_SUBQUERY_SERIES: usize = 50_000;

/// How many samples an expression has at most while it is worked out: of a selector with many
/// series, few steps are worked out at once.
const SAMPLES_AT_ONCE: usize = 1_000_000;

/// Structured PromQL evaluation error mapping cleanly to Prometheus HTTP status codes:
/// - `BadData` -> HTTP 400 (`errorType: "bad_data"`)
/// - `Execution` -> HTTP 422 (`errorType: "execution"`)
/// - `Timeout` -> HTTP 503 (`errorType: "timeout"`)
/// - `Storage` -> a read ClickHouse refused or did not answer, as the telemetry routes answer it
/// - `Internal` -> HTTP 500 unexplained server failure
#[derive(Debug, Clone, thiserror::Error)]
pub enum PromEvalError {
    #[error("{0}")]
    BadData(String),
    #[error("{0}")]
    Execution(String),
    #[error("{0}")]
    Timeout(String),
    #[error("{0}")]
    Storage(AnalyticsApiError),
    #[error("{0}")]
    Internal(String),
}

impl From<ClickHouseError> for PromEvalError {
    fn from(error: ClickHouseError) -> Self {
        match error {
            ClickHouseError::Timeout(message) => Self::Timeout(message),
            ClickHouseError::BadQuery(message) => Self::BadData(message),
            ClickHouseError::TooLarge { .. } | ClickHouseError::Away(_) => {
                Self::Storage(error.into())
            }
            other => Self::Internal(other.to_string()),
        }
    }
}

impl From<AnalyticsApiError> for PromEvalError {
    fn from(error: AnalyticsApiError) -> Self {
        match error {
            AnalyticsApiError::Timeout(message) => Self::Timeout(message),
            AnalyticsApiError::Internal(detail) => Self::Internal(detail),
            refusal => Self::Storage(refusal),
        }
    }
}

impl From<TextTooLong> for PromEvalError {
    fn from(too_long: TextTooLong) -> Self {
        Self::Execution(format!(
            "The labels this query makes are {too_long}. Select fewer series, or let label_replace, \
             label_join, count_values or group_left write less."
        ))
    }
}

/// What an expression is: one of the types of Prometheus (`resultType`).
#[derive(Debug, Clone)]
pub(in crate::promql_loki) enum EvalValue {
    Scalar(Vec<SamplePoint>),
    Vector(Vec<EvalSeries>),
    Matrix(Vec<EvalSeries>),
    String(String),
}

impl EvalValue {
    fn samples(&self) -> usize {
        match self {
            Self::Scalar(samples) => samples.len(),
            Self::Vector(series) | Self::Matrix(series) => {
                series.iter().map(|series| series.samples.len()).sum()
            }
            Self::String(_) => 0,
        }
    }
}

/// Refuses an expression that has no value at each step: a chart over time needs a number or an
/// instant vector.
pub(in crate::promql_loki) fn check_is_charted(expr: &RichPromExpr) -> Result<(), PromEvalError> {
    let refusal = match expr {
        RichPromExpr::MatrixSelector { .. } | RichPromExpr::Subquery { .. } => {
            "range vector expressions cannot be evaluated on query_range; wrap them in a range \
             function such as rate() or avg_over_time()"
        }
        RichPromExpr::String(_) => "bare string literal cannot be evaluated as a metric query",
        _ => return Ok(()),
    };
    Err(PromEvalError::BadData(refusal.to_string()))
}

/// The time a selector or a subquery looks back from at a step: `at` names another one, and
/// `offset_ms` moves it.
fn time_of(step_ms: i64, at: Option<AtModifier>, offset_ms: i64, query_ms: (i64, i64)) -> i64 {
    let time_ms = match at {
        None => step_ms,
        Some(AtModifier::Start) => query_ms.0,
        Some(AtModifier::End) => query_ms.1,
        Some(AtModifier::TimestampMs(time_ms)) => time_ms,
    };
    time_ms.saturating_sub(offset_ms)
}

/// The labels of two series that have a sample at the same step: nothing tells them apart.
#[derive(Debug)]
struct SameLabels(LabelMap);

impl From<SameLabels> for PromEvalError {
    fn from(SameLabels(labels): SameLabels) -> Self {
        let labels: Vec<String> = labels.iter().map(|(k, v)| format!("{k}={v:?}")).collect();
        Self::Execution(format!(
            "two series in the result have the same labels ({{{}}})",
            labels.join(", ")
        ))
    }
}

/// Series that are worked out a few steps at a time, by their labels.
#[derive(Debug, Default)]
struct JoinedSeries {
    all: Vec<EvalSeries>,
    places: HashMap<LabelMap, usize>,
}

impl JoinedSeries {
    /// Adds series to those that have the same labels: they are one, unless both have a sample at
    /// the same step.
    fn add(&mut self, series: Vec<EvalSeries>) -> Result<(), SameLabels> {
        for mut more in series {
            let Some(first) = more.samples.first() else {
                continue;
            };
            let Some(place) = self.places.get(&more.labels) else {
                self.places.insert(more.labels.clone(), self.all.len());
                self.all.push(more);
                continue;
            };
            let samples = &mut self.all[*place].samples;
            let is_later = samples.last().is_none_or(|last| last.ts_ms < first.ts_ms);
            samples.append(&mut more.samples);
            if is_later {
                continue;
            }
            samples.sort_by_key(|sample| sample.ts_ms);
            if samples
                .windows(2)
                .any(|pair| pair[0].ts_ms == pair[1].ts_ms)
            {
                return Err(SameLabels(more.labels));
            }
        }
        Ok(())
    }

    /// Like [`Self::add`], additionally capping distinct series and charging per-series
    /// structural + label heap bytes against `room` before inserting each new series.
    pub(super) fn add_bounded(
        &mut self,
        series: Vec<EvalSeries>,
        max_series: usize,
        room: &TextRoom,
    ) -> Result<(), PromEvalError> {
        for mut more in series {
            let Some(first) = more.samples.first() else {
                continue;
            };
            let Some(place) = self.places.get(&more.labels) else {
                if self.all.len() >= max_series {
                    return Err(PromEvalError::Execution(format!(
                        "maximum of series ({max_series}) reached in subquery. Shorten the \
                         subquery range, use a larger step, or aggregate fewer series."
                    )));
                }
                let label_bytes: usize = more
                    .labels
                    .iter()
                    .map(|(k, v)| k.len().saturating_add(v.len()))
                    .sum();
                room.take(SERIES_STRUCTURAL_OVERHEAD_BYTES.saturating_add(label_bytes))?;
                self.places.insert(more.labels.clone(), self.all.len());
                self.all.push(more);
                continue;
            };
            let samples = &mut self.all[*place].samples;
            let is_later = samples.last().is_none_or(|last| last.ts_ms < first.ts_ms);
            samples.append(&mut more.samples);
            if is_later {
                continue;
            }
            samples.sort_by_key(|sample| sample.ts_ms);
            if samples
                .windows(2)
                .any(|pair| pair[0].ts_ms == pair[1].ts_ms)
            {
                return Err(SameLabels(more.labels).into());
            }
        }
        Ok(())
    }
}

/// An expression that is worked out from the series read for it.
pub(in crate::promql_loki) struct Evaluation<'e> {
    expr: &'e RichPromExpr,
    series: &'e SeriesBySelector,
    /// From when to when it is asked for.
    query_ms: (i64, i64),
    /// How old the latest sample of a series may be.
    lookback_ms: i64,
    /// How many series it may answer, if there is a limit.
    most_series: Option<usize>,
    time: &'e WorkTime,
    /// How many steps are worked out at once.
    steps_at_once: usize,
    /// What its subqueries are at the steps so far, by where each is in the expression.
    subqueries: HashMap<*const RichPromExpr, SubqueryAnswer>,
    subquery_samples: SampleCount,
    /// The room left for the labels it makes: those it makes again for other steps count again,
    /// and those it reads do not.
    made_labels: TextRoom,
    /// Whether it is worked out when its data is there, and not what it comes to
    /// ([`Self::not_returned`]).
    asks_for_data: bool,
    /// The steps at which a number is not known that the function or aggregation takes that is
    /// worked out now, while it is asked for data.
    unknown_at: BTreeSet<i64>,
}

impl<'e> Evaluation<'e> {
    pub(in crate::promql_loki) fn of(
        expr: &'e RichPromExpr,
        series: &'e SeriesBySelector,
        query_ms: (i64, i64),
        time: &'e WorkTime,
    ) -> Self {
        let most_series = series.most_of_a_selector().max(1);
        Self {
            expr,
            series,
            query_ms,
            lookback_ms: DEFAULT_PROMQL_LOOKBACK_MS,
            most_series: None,
            time,
            steps_at_once: (SAMPLES_AT_ONCE / most_series).max(1),
            subqueries: HashMap::new(),
            subquery_samples: SampleCount::default(),
            made_labels: TextRoom::of_megabytes(MADE_LABELS_MB),
            asks_for_data: false,
            unknown_at: BTreeSet::new(),
        }
    }

    pub(in crate::promql_loki) fn looking_back(self, lookback_ms: i64) -> Self {
        Self {
            lookback_ms,
            ..self
        }
    }

    /// Refuses to answer more than `most` series. What it reads may be more.
    pub(in crate::promql_loki) fn answering_at_most(self, most: usize) -> Self {
        Self {
            most_series: Some(most),
            ..self
        }
    }

    /// Whether so many series may be answered, or the refusal, which begins with Loki's words.
    fn check_answered(&self, series: usize) -> Result<(), PromEvalError> {
        match self.most_series {
            Some(most) if series > most => Err(PromEvalError::Execution(format!(
                "maximum of series ({most}) reached for a single query. Aggregate it, such as \
                 sum by (level) (...), or ask for the largest, such as topk(10, ...)."
            ))),
            _ => Ok(()),
        }
    }

    /// What the expression is at one time.
    pub(in crate::promql_loki) fn at(mut self, time_ms: i64) -> Result<EvalValue, PromEvalError> {
        match self.value(self.expr, &[time_ms])? {
            EvalValue::Vector(series) => {
                let mut joined = JoinedSeries::default();
                joined.add(series)?;
                self.check_answered(joined.all.len())?;
                Ok(EvalValue::Vector(joined.all))
            }
            value => Ok(value),
        }
    }

    /// The series of a chart of the expression, by their labels, as Prometheus answers them:
    /// `topk` and `sort` order one step alone.
    pub(in crate::promql_loki) fn over(
        mut self,
        steps: &[i64],
    ) -> Result<Vec<EvalSeries>, PromEvalError> {
        check_is_charted(self.expr)?;
        let samples = SampleCount::default();
        let mut joined = JoinedSeries::default();
        for steps in steps.chunks(self.steps_at_once) {
            let value = self.value(self.expr, steps)?;
            samples.add(value.samples())?;
            joined.add(match value {
                EvalValue::Vector(series) | EvalValue::Matrix(series) => series,
                EvalValue::Scalar(samples) => vec![EvalSeries {
                    labels: LabelMap::new(),
                    samples,
                }],
                EvalValue::String(_) => Vec::new(),
            })?;
            self.check_answered(joined.all.len())?;
        }
        let mut series = joined.all;
        series.sort_by(|a, b| a.labels.cmp(&b.labels));
        Ok(series)
    }

    /// What `expr` is at each of `steps`. They only go on: an expression is never asked again for
    /// a step before the last one it was asked for.
    fn value(&mut self, expr: &RichPromExpr, steps: &[i64]) -> Result<EvalValue, PromEvalError> {
        let value = match expr {
            RichPromExpr::Number(number) => at_each(steps, |_| *number),
            RichPromExpr::String(text) => EvalValue::String(text.clone()),
            RichPromExpr::VectorSelector(selector) => {
                EvalValue::Vector(self.latest_samples(selector, steps, |sample| sample.value)?)
            }
            RichPromExpr::MatrixSelector { .. } | RichPromExpr::Subquery { .. } => {
                self.range_vector(expr, steps, "matrix")?.into_matrix()
            }
            RichPromExpr::UnaryNeg(inner) => negated(self.value(inner, steps)?)?,
            RichPromExpr::Binary {
                op,
                return_bool,
                matching,
                lhs,
                rhs,
            } => {
                let left = self.value(lhs, steps)?;
                let right = self.value(rhs, steps)?;
                let operator = Operator {
                    op: *op,
                    return_bool: *return_bool,
                    matching: matching.as_deref(),
                    room: &self.made_labels,
                };
                if self.asks_for_data {
                    operator.data(left, right, steps)?
                } else {
                    operator.answer(left, right, steps)?
                }
            }
            RichPromExpr::Aggregation {
                op,
                grouping,
                param,
                expr,
            } => {
                let input = self.value(expr, steps)?;
                let (grouping, param) = (grouping.as_ref(), param.as_deref());
                if self.asks_for_data {
                    self.data_of_aggregation(*op, grouping, param, input, steps)?
                } else {
                    self.aggregated(*op, grouping, param, input, steps)?
                }
            }
            RichPromExpr::Call { name, args } => {
                let call = Call { name, args, steps };
                if self.asks_for_data {
                    self.data_of_call(call)?
                } else {
                    self.call(call)?
                }
            }
        };
        let value = if self.asks_for_data {
            together(value)
        } else {
            value
        };
        self.time.spend(steps.len() + value.samples())?;
        Ok(value)
    }

    /// What `value_of` says of the latest sample each series of a selector has at each of `steps`,
    /// unless it is too old or the series has ended since.
    fn latest_samples(
        &self,
        picked: &RichVectorSelector,
        steps: &[i64],
        value_of: fn(&SamplePoint) -> f64,
    ) -> Result<Vec<EvalSeries>, PromEvalError> {
        let (at, selector) = (picked.at, &picked.selector);
        let times: Vec<i64> = steps
            .iter()
            .map(|step| time_of(*step, at, selector.offset_ms, self.query_ms))
            .collect();
        let mut answer = Vec::new();
        for series in self.series.of(selector) {
            let ends = &series.stale_timestamps_ms;
            let (mut taken, mut ended) = (0, 0);
            let mut samples = Vec::new();
            for (&ts_ms, &time_ms) in steps.iter().zip(&times) {
                taken = count_passed(&series.samples, taken, |sample| sample.ts_ms <= time_ms);
                ended = count_passed(ends, ended, |end_ms| *end_ms <= time_ms);
                let Some(latest) = series.samples[..taken].last() else {
                    continue;
                };
                let is_recent = latest.ts_ms > time_ms.saturating_sub(self.lookback_ms);
                // Its sender said that it ended (#11647): no old value stands for it.
                let has_ended = ends[..ended].last().is_some_and(|end| *end >= latest.ts_ms);
                if is_recent && !has_ended {
                    let value = value_of(latest);
                    samples.push(SamplePoint { ts_ms, value });
                }
            }
            self.time.spend(steps.len())?;
            if !samples.is_empty() {
                answer.push(EvalSeries {
                    labels: series.labels.clone(),
                    samples,
                });
            }
        }
        Ok(answer)
    }

    /// What an aggregation of `input` is at each of `steps`.
    fn aggregated(
        &mut self,
        op: PromAggOp,
        grouping: Option<&Grouping>,
        parameter: Option<&RichPromExpr>,
        input: EvalValue,
        steps: &[i64],
    ) -> Result<EvalValue, PromEvalError> {
        let EvalValue::Vector(input) = input else {
            return Err(PromEvalError::BadData(format!(
                "{op:?}(...) requires an instant vector expression"
            )));
        };
        let parameters = |name| Call {
            name,
            args: parameter.map_or(&[], std::slice::from_ref),
            steps,
        };
        Ok(EvalValue::Vector(match (op, parameter) {
            (PromAggOp::CountValues, _) => {
                let label = parameters("count_values").string(0)?;
                count_values(label, grouping, &input, steps, &self.made_labels)?
            }
            (_, Some(_)) => {
                let parameter = self.scalar(parameters("aggregation"), 0)?;
                let ranked = match op {
                    PromAggOp::Topk => Some("topk"),
                    PromAggOp::Bottomk => Some("bottomk"),
                    _ => None,
                };
                let is_no_number = parameter.iter().any(|sample| sample.value.is_nan());
                if let Some(name) = ranked.filter(|_| is_no_number) {
                    return Err(PromEvalError::Execution(format!(
                        "The number of series {name}() keeps is not a number."
                    )));
                }
                eval_aggregation(op, grouping, &parameter, &input, steps)
            }
            (_, None) => eval_aggregation(op, grouping, &[], &input, steps),
        }))
    }
}

/// The number that `value_of` makes of each of `steps`.
fn at_each(steps: &[i64], value_of: impl Fn(i64) -> f64) -> EvalValue {
    let samples = steps.iter().map(|&ts_ms| SamplePoint {
        ts_ms,
        value: value_of(ts_ms),
    });
    EvalValue::Scalar(samples.collect())
}

fn negated(value: EvalValue) -> Result<EvalValue, PromEvalError> {
    match value {
        EvalValue::Scalar(mut samples) => {
            for sample in &mut samples {
                sample.value = -sample.value;
            }
            Ok(EvalValue::Scalar(samples))
        }
        EvalValue::Vector(series) => Ok(functions::map_values(series, |sample| -sample.value)),
        EvalValue::Matrix(_) | EvalValue::String(_) => Err(PromEvalError::BadData(
            "unary '-' works on a number or an instant vector".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::promql_check::{
        find_promql_import_problem, promql_function, PromValueType, PROMQL_FUNCTION_NAMES,
    };

    const MINUTE_MS: i64 = 60_000;
    // Aligned to a minute, like the steps of a subquery.
    const START_MS: i64 = 1_700_000_040_000;

    /// A series of the metric `name`, whose samples come at seconds after [`START_MS`].
    fn raw_series(name: &str, instance: &str, samples: &[(i64, f64)]) -> RawSeries {
        let labels = [("__name__", name), ("instance", instance)];
        let samples = samples.iter().map(|(second, value)| SamplePoint {
            ts_ms: START_MS + second * 1_000,
            value: *value,
        });
        RawSeries {
            labels: labels
                .into_iter()
                .filter(|(_, value)| !value.is_empty())
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            samples: samples.collect(),
            stale_timestamps_ms: Vec::new(),
        }
    }

    fn evaluate<T>(
        query: &str,
        series: &SeriesBySelector,
        query_ms: (i64, i64),
        answer: impl FnOnce(Evaluation<'_>) -> Result<T, PromEvalError>,
    ) -> Result<T, Box<dyn std::error::Error>> {
        let expr = parse_promql_rich(query)?;
        let time = WorkTime::of(Duration::from_secs(30), Arc::default());
        let answer = answer(Evaluation::of(&expr, series, query_ms, &time));
        answer.map_err(|error| format!("{query}: {error}").into())
    }

    /// What a query is at one time: the `instance` and the value of each series.
    fn values_at(
        query: &str,
        series: &SeriesBySelector,
        query_ms: (i64, i64),
        time_ms: i64,
    ) -> Result<Vec<(String, f64)>, Box<dyn std::error::Error>> {
        let value = evaluate(query, series, query_ms, |evaluation| evaluation.at(time_ms))?;
        let EvalValue::Vector(series) = value else {
            return Err(format!("{query} answers no vector").into());
        };
        let values = series.into_iter().map(|series| {
            let instance = series.labels.get("instance").cloned();
            (instance.unwrap_or_default(), series.samples[0].value)
        });
        Ok(values.collect())
    }

    #[test]
    fn stale_markers_subqueries_at_modifiers_and_functions_are_worked_out(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut ten = raw_series("m", "pod-10", &[(0, 10.0), (60, 20.0), (120, 30.0)]);
        ten.stale_timestamps_ms = vec![START_MS + 150_000];
        let two = raw_series("m", "pod-2", &[(0, 1.0), (60, 2.0), (120, 3.0)]);
        let series = SeriesBySelector::named([("m".to_string(), vec![ten, two])].into());
        let query_ms = (START_MS, START_MS + 3 * MINUTE_MS);
        let at = |minutes: i64| START_MS + minutes * MINUTE_MS;
        let of = |ten: f64, two: f64| vec![("pod-10".to_string(), ten), ("pod-2".to_string(), two)];

        // pod-10 ended after its last sample.
        let only_two = vec![("pod-2".to_string(), 3.0)];
        assert_eq!(values_at("m", &series, query_ms, at(3))?, only_two);
        assert_eq!(values_at("m", &series, query_ms, at(2))?, of(30.0, 3.0));
        // The start of the query, long before it.
        assert_eq!(
            values_at("m @ start()", &series, query_ms, at(3))?,
            of(10.0, 1.0)
        );
        // An offset may look forward.
        assert_eq!(
            values_at("m offset -1m", &series, query_ms, at(0))?,
            of(20.0, 2.0)
        );
        let subquery = "max_over_time((m * 2)[2m:1m])";
        assert_eq!(
            values_at(subquery, &series, query_ms, at(2))?,
            of(60.0, 6.0)
        );
        let by_label = r#"sort_by_label(m, "instance")"#;
        let mut sorted = of(30.0, 3.0);
        sorted.reverse();
        assert_eq!(values_at(by_label, &series, query_ms, at(2))?, sorted);

        // When series share the named sort label, compare_label_maps breaks ties by full label set
        // (differing key, differing value, and differing map length).
        let tied_raw = vec![
            RawSeries {
                labels: BTreeMap::from([
                    ("__name__".to_string(), "m".to_string()),
                    ("env".to_string(), "prod".to_string()),
                    ("z".to_string(), "1".to_string()),
                ]),
                samples: vec![SamplePoint {
                    ts_ms: at(0),
                    value: 1.0,
                }],
                stale_timestamps_ms: Vec::new(),
            },
            RawSeries {
                labels: BTreeMap::from([
                    ("__name__".to_string(), "m".to_string()),
                    ("env".to_string(), "prod".to_string()),
                    ("a".to_string(), "2".to_string()),
                ]),
                samples: vec![SamplePoint {
                    ts_ms: at(0),
                    value: 2.0,
                }],
                stale_timestamps_ms: Vec::new(),
            },
            RawSeries {
                labels: BTreeMap::from([
                    ("__name__".to_string(), "m".to_string()),
                    ("env".to_string(), "prod".to_string()),
                    ("a".to_string(), "1".to_string()),
                    ("extra".to_string(), "x".to_string()),
                ]),
                samples: vec![SamplePoint {
                    ts_ms: at(0),
                    value: 3.0,
                }],
                stale_timestamps_ms: Vec::new(),
            },
            RawSeries {
                labels: BTreeMap::from([
                    ("__name__".to_string(), "m".to_string()),
                    ("env".to_string(), "prod".to_string()),
                    ("a".to_string(), "1".to_string()),
                ]),
                samples: vec![SamplePoint {
                    ts_ms: at(0),
                    value: 4.0,
                }],
                stale_timestamps_ms: Vec::new(),
            },
        ];
        let tied = SeriesBySelector::named([("m".to_string(), tied_raw)].into());
        let asc: Vec<f64> = values_at(r#"sort_by_label(m, "env")"#, &tied, query_ms, at(0))?
            .into_iter()
            .map(|(_, v)| v)
            .collect();
        assert_eq!(asc, vec![4.0, 3.0, 2.0, 1.0]);
        let desc: Vec<f64> = values_at(r#"sort_by_label_desc(m, "env")"#, &tied, query_ms, at(0))?
            .into_iter()
            .map(|(_, v)| v)
            .collect();
        assert_eq!(desc, vec![1.0, 2.0, 3.0, 4.0]);

        for (query, expected) in [
            ("pi()", std::f64::consts::PI),
            ("time()", at(0) as f64 / 1000.0),
            ("scalar(vector(3))", 3.0),
        ] {
            let value = evaluate(query, &series, query_ms, |evaluation| evaluation.at(at(0)))?;
            let EvalValue::Scalar(samples) = value else {
                return Err(format!("{query} answers no number").into());
            };
            assert!((samples[0].value - expected).abs() < 1e-9, "{query}");
        }

        let expr = parse_promql_rich("holt_winters(m[3m], 1.5, 0.5)")?;
        let time = WorkTime::of(Duration::from_secs(30), Arc::default());
        let refused = Evaluation::of(&expr, &series, query_ms, &time).at(at(2));
        assert!(matches!(refused, Err(PromEvalError::Execution(_))));

        for query in [
            "vector(time())",
            "holt_winters(m[3m], 0.5, 0.5)",
            "double_exponential_smoothing(m[3m], 0.5, 0.5)",
            "mad_over_time(m[3m])",
            "present_over_time(m[3m])",
            "sin(vector(pi() / 2))",
            "cos(vector(0))",
            "tan(vector(0))",
            "asin(vector(0))",
            "acos(vector(1))",
            "atan(vector(0))",
            "sinh(vector(0))",
            "cosh(vector(0))",
            "tanh(vector(0))",
            "asinh(vector(0))",
            "acosh(vector(1))",
            "atanh(vector(0))",
            "deg(vector(pi()))",
            "rad(vector(180))",
            "day_of_year()",
            "days_in_month()",
        ] {
            assert!(
                !values_at(query, &series, query_ms, at(2))?.is_empty(),
                "{query}"
            );
        }
        // A bound that is no number, as of a metric that has no series.
        let clamped = values_at("clamp(m, scalar(none), 5)", &series, query_ms, at(2))?;
        assert!(clamped.len() == 2 && clamped.iter().all(|(_, value)| value.is_nan()));
        Ok(())
    }

    /// A range and an offset may reach further than a time can say.
    #[test]
    fn a_range_longer_than_all_times_reads_what_there_is() -> Result<(), Box<dyn std::error::Error>>
    {
        let one = vec![raw_series("m", "", &[(0, 3.0)])];
        let series = SeriesBySelector::named([("m".to_string(), one)].into());
        for (query, found) in [
            ("count_over_time(m[300000y])", 1),
            ("count_over_time(m[9223372036854775807w])", 1),
            (
                "count_over_time(m[9223372036854775807w] offset 9223372036854775807w)",
                0,
            ),
            (
                "count_over_time(m[9223372036854775807w:1000000y] offset 9223372036854775807w)",
                0,
            ),
            ("m offset 9223372036854775807w", 0),
            ("m offset -9223372036854775807w", 0),
            ("rate(m[9223372036854775807w])", 0),
        ] {
            let answer = values_at(query, &series, (START_MS, START_MS), START_MS)?;
            assert_eq!(answer.len(), found, "{query}");
        }
        Ok(())
    }

    /// The numbers are those of the Node server's evaluator, which are Prometheus' own.
    #[test]
    fn a_change_is_carried_on_to_the_edges_of_its_range_as_prometheus_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const HOUR_MS: i64 = 60 * MINUTE_MS;
        let end_ms = START_MS + HOUR_MS;
        // A value a minute, up to the end of the hour.
        let each_minute = |values: &[f64]| -> Vec<(i64, f64)> {
            let minutes_ago = (0..60).rev().skip(60 - values.len());
            minutes_ago
                .zip(values)
                .map(|(minutes, value)| (HOUR_MS / 1000 - minutes * 60, *value))
                .collect()
        };
        let series = [
            // Of a program that was started four minutes ago.
            ("begun", each_minute(&[0.0, 10.0, 25.0, 40.0, 50.0])),
            (
                "restarted",
                each_minute(&[100.0, 110.0, 120.0, 5.0, 15.0, 35.0, 2.0, 12.0, 22.0, 40.0]),
            ),
            // With points missing.
            (
                "sparse",
                vec![
                    (3310, 5.0),
                    (3325, 12.0),
                    (3400, 30.0),
                    (3415, 31.0),
                    (3580, 90.0),
                ],
            ),
            // It had counted long before the first point there is.
            (
                "old",
                each_minute(&[1000.0, 1010.0, 1025.0, 1040.0, 1050.0]),
            ),
            ("temp", each_minute(&[20.0, 22.0, 21.0, 25.0, 19.0])),
        ];
        let series =
            series.map(|(name, samples)| (name.to_string(), vec![raw_series(name, "", &samples)]));
        let series = SeriesBySelector::named(series.into());

        for (query, expected) in [
            ("increase(begun[1h])", Some(50.0)),
            ("rate(begun[1h]) * 3600", Some(50.0)),
            ("increase(begun[5m])", Some(50.0)),
            ("increase(begun[2m])", Some(20.0)),
            ("increase(restarted[1h])", Some(100.277_777_777_777_79)),
            ("increase(restarted[5m])", Some(50.0)),
            ("rate(restarted[10m])", Some(0.175_925_925_925_925_93)),
            ("increase(sparse[1h])", Some(96.296_296_296_296_29)),
            ("increase(sparse[5m])", Some(94.444_444_444_444_44)),
            ("rate(sparse[5m])", Some(0.314_814_814_814_814_8)),
            // One point tells of no change.
            ("rate(sparse[2m])", None),
            ("increase(old[1h])", Some(56.25)),
            ("rate(old[5m])", Some(0.208_333_333_333_333_34)),
            ("delta(temp[1h])", Some(-1.125)),
            ("delta(temp[5m])", Some(-1.25)),
            ("delta(temp[90s])", Some(-9.0)),
            // Of the steps of another query.
            ("increase(begun[1h:1m])", Some(50.0)),
            ("delta(temp[1h:1m])", Some(-1.125)),
            ("rate(restarted[10m:1m])", Some(0.175_925_925_925_925_93)),
        ] {
            let answer = values_at(query, &series, (end_ms, end_ms), end_ms)?;
            let value = answer.first().map(|(_, value)| *value);
            let is_expected = match (value, expected) {
                (Some(value), Some(expected)) => (value - expected).abs() < 1e-9,
                (value, expected) => value == expected,
            };
            assert!(is_expected, "{query}: {value:?}, not {expected:?}");
        }
        Ok(())
    }

    /// Most of these are the cases of Prometheus' own tests.
    #[test]
    fn functions_and_operators_answer_what_prometheus_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const NO_NUMBER: f64 = f64::NAN;
        // A value every five minutes.
        let counter = [
            0.0, 10.0, 20.0, 30.0, 40.0, 0.0, 10.0, 20.0, 30.0, 40.0, 50.0,
        ];
        let counter: Vec<(i64, f64)> = (0..).step_by(300).zip(counter).collect();
        let of_instances = |name: &str, values: &[f64]| -> Vec<RawSeries> {
            let numbered = values.iter().zip(1..);
            let series = |(value, number): (&f64, u32)| {
                raw_series(name, &number.to_string(), &[(0, *value)])
            };
            numbered.map(series).collect()
        };
        let one = |name: &str, samples: &[(i64, f64)]| vec![raw_series(name, "", samples)];
        let every_ten_seconds = |values: &[f64]| -> Vec<(i64, f64)> {
            (0..).step_by(10).zip(values.iter().copied()).collect()
        };
        let far_apart = [1.0, 1e100, 1.0, -1e100];
        let series = [
            ("counter", one("counter", &counter)),
            ("metric", one("metric", &[(0, 1.0), (10, 1.0)])),
            ("x", one("x", &[(0, 0.0), (10, NO_NUMBER), (20, 0.0)])),
            (
                "unknown",
                one("unknown", &[(0, NO_NUMBER), (10, NO_NUMBER)]),
            ),
            ("tiny", one("tiny", &[(0, 0.0), (10, 1e-20)])),
            (
                "endless",
                one("endless", &every_ten_seconds(&[f64::INFINITY; 3])),
            ),
            ("flat", one("flat", &every_ten_seconds(&[0.1; 3]))),
            (
                "uneven",
                one("uneven", &every_ten_seconds(&[0.0, 1.0, 4.0])),
            ),
            (
                "gaps",
                one("gaps", &every_ten_seconds(&[NO_NUMBER, 3.0, 1.0, 2.0])),
            ),
            (
                "far_apart",
                one("far_apart", &every_ten_seconds(&far_apart)),
            ),
            ("instances", of_instances("instances", &far_apart)),
            (
                "error_rate",
                of_instances("error_rate", &[0.1, NO_NUMBER, 0.3]),
            ),
            ("trigy", one("trigy", &[(0, 10.0)])),
            ("trigx", one("trigx", &[(0, 20.0)])),
        ];
        let series = series.map(|(name, series)| (name.to_string(), series));
        let series = SeriesBySelector::named(series.into());

        let start = START_MS / 1_000;
        let (ten, end) = (start + 10, start + 3_000);
        let end_of_counter = format!("predict_linear(counter[51m] @ {end}, 3600)");
        for (seconds, query, expected) in [
            // When a sample was taken, and not when it is asked about.
            (5, "timestamp(metric)", start as f64),
            (10, "timestamp((metric))", ten as f64),
            (200, "timestamp(metric)", ten as f64),
            (200, "timestamp(metric offset 195s)", start as f64),
            (200, "time() - timestamp(metric)", 190.0),
            // What is worked out of samples has the time it is asked about.
            (200, "timestamp(-metric)", (start + 200) as f64),
            (200, "timestamp(timestamp(metric))", (start + 200) as f64),
            (3_000, "deriv(counter[51m])", 0.010_606_060_606_060_607),
            // From the time it is asked about, whenever the window was.
            (
                3_000,
                "predict_linear(counter[51m], 3600)",
                76.818_181_818_181_81,
            ),
            (600, &end_of_counter, 51.363_636_363_636_37),
            (4_200, &end_of_counter, 89.545_454_545_454_55),
            (
                4_200,
                "predict_linear(counter[51m] offset 20m, 3600)",
                89.545_454_545_454_55,
            ),
            (30, "predict_linear(flat[1m], 3600)", 0.1),
            (30, "deriv(flat[1m])", 0.0),
            (30, "deriv(endless[1m])", NO_NUMBER),
            (30, "changes(x[1m])", 2.0),
            (30, "changes(unknown[1m])", 0.0),
            (30, "changes(tiny[1m])", 1.0),
            (30, "quantile_over_time(0.75, uneven[1m])", 2.5),
            (30, "quantile_over_time(0.8, uneven[1m])", 2.8),
            // No number is below all numbers.
            (30, "quantile_over_time(1, gaps[1m])", 3.0),
            (30, "quantile_over_time(0, gaps[1m])", NO_NUMBER),
            (30, "quantile(1, error_rate)", 0.3),
            // Small numbers count beside large ones.
            (30, "sum_over_time(far_apart[1m])", 2.0),
            (30, "avg_over_time(far_apart[1m])", 0.5),
            (30, "sum(instances)", 2.0),
            (30, "avg(instances)", 0.5),
            (30, "trigy atan2 trigx", 0.463_647_609_000_806_1),
            (30, "trigy atan2 unknown", NO_NUMBER),
            (30, "trigy + trigy ATAN2 trigx * 2", 10.927_295_218_001_612),
        ] {
            let time_ms = START_MS + seconds * 1_000;
            let answer = values_at(query, &series, (time_ms, time_ms), time_ms)?;
            let [(_, value)] = answer[..] else {
                return Err(format!("{query} answers {answer:?}").into());
            };
            let is_expected =
                (value - expected).abs() < 1e-9 || (value.is_nan() && expected.is_nan());
            assert!(is_expected, "{query}: {value}, not {expected}");
        }
        Ok(())
    }

    /// The check of an imported query lets each of them through, and a model that writes a query
    /// is told of them.
    #[test]
    fn every_function_of_the_list_is_run() -> Result<(), Box<dyn std::error::Error>> {
        let samples = [(0, 1.0), (60, 2.0), (120, 3.0)];
        let series = vec![raw_series("m", "a", &samples)];
        let series = SeriesBySelector::named([("m".to_string(), series)].into());
        let time_ms = START_MS + 2 * MINUTE_MS;
        let answer =
            |query: &str| evaluate(query, &series, (time_ms, time_ms), |all| all.at(time_ms));

        for name in PROMQL_FUNCTION_NAMES {
            let signature = promql_function(name).ok_or(*name)?;
            let argument = |of_type: &PromValueType| match of_type {
                PromValueType::Scalar => "0.5",
                PromValueType::InstantVector => "m",
                PromValueType::RangeVector => "m[5m]",
                PromValueType::String => "'x'",
            };
            let arguments: Vec<&str> = signature.arg_types.iter().map(argument).collect();
            let query = format!("{name}({})", arguments.join(", "));
            assert_eq!(find_promql_import_problem(&query), None, "{query}");
            let returned = match answer(&query)? {
                EvalValue::Scalar(_) => PromValueType::Scalar,
                EvalValue::Vector(_) => PromValueType::InstantVector,
                EvalValue::Matrix(_) => PromValueType::RangeVector,
                EvalValue::String(_) => PromValueType::String,
            };
            assert_eq!(returned, signature.return_type, "{query}");
        }
        for query in ["no_such_function(m)", "histogram_sum(m)", "sum_over(m[5m])"] {
            assert!(find_promql_import_problem(query).is_some(), "{query}");
            assert!(answer(query).is_err(), "{query}");
        }
        Ok(())
    }

    /// An imported query is checked before it is used: what the check lets through is run, and
    /// what it refuses is not.
    #[test]
    fn the_check_of_an_import_accepts_the_ranges_that_are_run(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let samples = [(0, 1.0), (60, 2.0), (120, 4.0)];
        let series = vec![raw_series("m", "a", &samples)];
        let series = SeriesBySelector::named([("m".to_string(), series)].into());
        let time_ms = START_MS + 2 * MINUTE_MS;
        let charted = |query: &str| {
            evaluate(query, &series, (time_ms, time_ms), |all| {
                all.over(&[time_ms])
            })
        };
        for query in [
            "m offset 1m",
            "m offset -1m",
            "m @ start()",
            "m @ end() offset 1m",
            "m offset 1m @ 1700000100",
            "rate(m[5m])",
            "rate(m[5m] offset 1m)",
            "rate(m[5m] @ end())",
            "rate(m[5m:1m])",
            "max_over_time(rate(m[2m])[5m:1m])",
            "max_over_time((m * 2)[5m:])",
            "max_over_time(sum(m)[5m:1m] offset 1m)",
            "max_over_time(m[5m:1m] @ end() offset -1m)",
            "max_over_time(max_over_time(m[2m:1m])[5m:1m])",
            "max_over_time(vector(1)[5m:1m])",
            "-max_over_time(m[5m:1m]) ^ 2",
        ] {
            assert_eq!(find_promql_import_problem(query), None, "{query}");
            charted(query)?;
        }
        for query in [
            "m[5m]",
            "m[5m] offset 1m",
            "m[5m:1m]",
            "m[5m:1m] @ end()",
            "rate(m)",
            "rate(sum(m)[5m])",
            "rate(m offset 1m [5m])",
            "abs(m[5m:1m])",
            "sum(m[5m:1m])",
            "-m[5m:1m]",
            "m[5m:1m] + 1",
            "max_over_time(-m[5m:1m])",
            "max_over_time(m[5m][5m:1m])",
            "max_over_time(m[5m:1m][5m:1m])",
            "max_over_time(1[5m:1m])",
            "max_over_time('m'[5m:1m])",
            "sum(m) offset 1m",
            "sum(m) @ end()",
        ] {
            assert!(find_promql_import_problem(query).is_some(), "{query}");
            assert!(charted(query).is_err(), "{query}");
        }
        Ok(())
    }

    /// A sign binds as a multiplication does.
    #[test]
    fn a_power_is_worked_out_before_its_sign() -> Result<(), Box<dyn std::error::Error>> {
        let three = raw_series("m", "three", &[(0, 3.0)]);
        let two = raw_series("m", "two", &[(0, -2.0)]);
        let series = SeriesBySelector::named([("m".to_string(), vec![three, two])].into());
        let query_ms = (START_MS, START_MS);
        for (query, expected) in [
            ("-2 ^ 2", -4.0),
            ("(-2) ^ 2", 4.0),
            ("- -2 ^ 2", 4.0),
            ("2 ^ -1", 0.5),
            ("2 ^ -1 * 3", 1.5),
            ("2 ^ -2 ^ 2", 0.0625),
            ("-2 * 3", -6.0),
            ("-2 + 3", 1.0),
            ("1 - 2 ^ 2", -3.0),
        ] {
            let value = evaluate(query, &series, query_ms, |all| all.at(START_MS))?;
            let EvalValue::Scalar(samples) = value else {
                return Err(format!("{query} answers no number").into());
            };
            assert_eq!(samples[0].value, expected, "{query}");
        }
        for (query, of_three, of_two) in [
            ("-m ^ 2", -9.0, -4.0),
            ("(-m) ^ 2", 9.0, 4.0),
            ("-m * 3", -9.0, 6.0),
        ] {
            let expected = [("three".to_string(), of_three), ("two".to_string(), of_two)];
            let values = values_at(query, &series, query_ms, START_MS)?;
            assert_eq!(values, expected, "{query}");
        }
        Ok(())
    }

    /// The histograms of Prometheus' own tests.
    #[test]
    fn quantiles_of_histograms_are_those_of_prometheus() -> Result<(), Box<dyn std::error::Error>> {
        const NO_NUMBER: f64 = f64::NAN;
        let histogram = |name: &str, buckets: &[(&str, f64)]| {
            let bucket = |(bound, count): &(&str, f64)| {
                let mut bucket = raw_series(name, "", &[(0, *count)]);
                bucket.labels.insert("le".to_string(), bound.to_string());
                bucket
            };
            let buckets: Vec<RawSeries> = buckets.iter().map(bucket).collect();
            (name.to_string(), buckets)
        };
        let series = [
            histogram(
                "positive",
                &[("+Inf", 120.0), ("1e0", 110.0), (".2", 70.0), ("0.1", 50.0)],
            ),
            histogram(
                "negative",
                &[("-.2", 10.0), ("-0.1", 20.0), ("0.3", 20.0), ("+Inf", 30.0)],
            ),
            // One bound in three spellings.
            histogram(
                "mixed",
                &[
                    ("0.1", 10.0),
                    ("0.2", 10.0),
                    ("2e-1", 10.0),
                    ("2.0e-1", 10.0),
                    ("+Inf", 40.0),
                ],
            ),
            // Buckets that were read at different times.
            histogram(
                "falling",
                &[
                    ("0.1", 20.0),
                    ("1", 10.0),
                    ("10", 50.0),
                    ("100", 40.0),
                    ("1000", 90.0),
                    ("+Inf", 80.0),
                ],
            ),
            // The sums of rates differ by a hair.
            histogram(
                "inexact",
                &[
                    ("10", 10.0),
                    ("15", 15.0),
                    ("20", 15.000_000_000_01),
                    ("30", 15.0),
                    ("+Inf", 15.000_000_000_01),
                ],
            ),
            histogram("no_end", &[("0.1", 50.0), ("0.2", 70.0)]),
            histogram("only_end", &[("+Inf", 10.0)]),
            histogram("unused", &[("0.1", 0.0), ("0.2", 0.0), ("+Inf", 0.0)]),
            histogram("unknown", &[("0.1", NO_NUMBER), ("+Inf", NO_NUMBER)]),
        ];
        let series = SeriesBySelector::named(series.into());

        for (histogram, phi, expected) in [
            ("positive", "-0.1", f64::NEG_INFINITY),
            ("positive", "1.01", f64::INFINITY),
            ("positive", "NaN", NO_NUMBER),
            ("positive", "0", 0.0),
            ("positive", "0.2", 0.048),
            ("positive", "0.5", 0.15),
            ("positive", "0.8", 0.72),
            ("positive", "1", 1.0),
            ("negative", "0", -0.2),
            ("negative", "0.2", -0.2),
            ("negative", "0.5", -0.15),
            ("negative", "0.8", 0.3),
            ("negative", "1", 0.3),
            ("mixed", "0.5", 0.15),
            ("falling", "0.01", 0.0045),
            ("falling", "0.5", 8.5),
            ("falling", "0.99", 979.75),
            ("inexact", "0.5", 7.5),
            ("inexact", "0.9", 13.5),
            ("inexact", "0.99", 14.85),
            ("inexact", "1", 15.0),
            ("no_end", "0.5", NO_NUMBER),
            ("only_end", "0.5", NO_NUMBER),
            ("unused", "0.5", NO_NUMBER),
            ("unknown", "0.5", NO_NUMBER),
        ] {
            let query = format!("histogram_quantile({phi}, {histogram})");
            let answer = values_at(&query, &series, (START_MS, START_MS), START_MS)?;
            let [(_, value)] = answer[..] else {
                return Err(format!("{query} answers {answer:?}").into());
            };
            let is_expected = value == expected
                || (value - expected).abs() < 1e-9
                || (value.is_nan() && expected.is_nan());
            assert!(is_expected, "{query}: {value}, not {expected}");
        }
        Ok(())
    }

    #[test]
    fn what_is_absent_has_the_labels_that_its_query_gives_a_value(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let nothing = SeriesBySelector::named(BTreeMap::new());
        for (query, labels) in [
            ("absent(up)", &[][..]),
            (
                r#"absent(up{job="testjob", instance="testinstance", method=~".x"})"#,
                &[("instance", "testinstance"), ("job", "testjob")],
            ),
            (
                r#"absent(up{job="testjob",job="testjob2",job="three",foo="bar"})"#,
                &[("foo", "bar")],
            ),
            (
                r#"absent(up{job="testjob",job=~"testjob2",foo="bar"})"#,
                &[("foo", "bar")],
            ),
            (r#"absent(up{job="", foo="bar"})"#, &[("foo", "bar")]),
            (r#"absent_over_time(up{job="a", job!="b"}[5m])"#, &[]),
        ] {
            let value = evaluate(query, &nothing, (START_MS, START_MS), |evaluation| {
                evaluation.at(START_MS)
            })?;
            let EvalValue::Vector(answer) = value else {
                return Err(format!("{query} answers no vector").into());
            };
            let labels: LabelMap = labels
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();
            assert_eq!(answer.len(), 1, "{query}");
            assert_eq!(answer[0].labels, labels, "{query}");
        }
        Ok(())
    }

    /// Of a chart with many series and steps, a few steps are worked out at a time.
    #[test]
    fn steps_worked_out_in_parts_are_one_chart() -> Result<(), Box<dyn std::error::Error>> {
        let of = |instance: &str, from: i64, to: i64| {
            let samples: Vec<(i64, f64)> = (from..to)
                .map(|minute| (minute * 60, (minute * minute % 97) as f64))
                .collect();
            raw_series("m", instance, &samples)
        };
        // One comes later, one goes, and one is there for some minutes.
        let series = vec![
            of("a", 0, 200),
            of("b", 50, 200),
            of("c", 0, 90),
            of("d", 40, 43),
        ];
        let series = SeriesBySelector::named([("m".to_string(), series)].into());
        let steps: Vec<i64> = (0..200)
            .map(|minute| START_MS + minute * MINUTE_MS)
            .collect();
        let query_ms = (START_MS, START_MS + 199 * MINUTE_MS);

        for query in [
            "m",
            "-m",
            "3",
            "m offset 7m",
            "m @ end()",
            "sum(m) + 1",
            "topk(2, m)",
            "rate(m[10m])",
            "sum_over_time(max_over_time(m[5m])[20m:2m])",
            "max_over_time(sum_over_time(m[7m:3m])[20m:2m] offset 3m)",
            "count_over_time((m > 40)[30m:1m])",
            "absent(m > 95)",
            "histogram_quantile(0.5, m)",
            "m and m offset 1m or vector(1)",
        ] {
            let mut charts = Vec::new();
            for steps_at_once in [1, 7, 1_000] {
                let chart = evaluate(query, &series, query_ms, |mut evaluation| {
                    evaluation.steps_at_once = steps_at_once;
                    evaluation.over(&steps)
                })?;
                let chart: Vec<_> = chart
                    .into_iter()
                    .map(|series| {
                        let samples = series
                            .samples
                            .iter()
                            .map(|sample| (sample.ts_ms, sample.value));
                        (series.labels, samples.collect::<Vec<_>>())
                    })
                    .collect();
                charts.push(chart);
            }
            assert!(charts[0] == charts[2] && charts[1] == charts[2], "{query}");
            assert_eq!(
                charts[0].is_empty(),
                query.starts_with("histogram"),
                "{query}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_query_that_is_worked_on_for_too_long_is_a_time_out(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let steps: Vec<i64> = (0..11_000).collect();
        let nothing = SeriesBySelector::default();
        for query in [
            "max_over_time(vector(1)[1d:1s])",
            "time() + time() + time()",
        ] {
            let expr = parse_promql_rich(query)?;
            let time = WorkTime::of(Duration::ZERO, Arc::default());
            let answer = Evaluation::of(&expr, &nothing, (0, 11_000), &time).over(&steps);
            let error = answer.err().ok_or("it was worked out in no time")?;
            let refusal = prom_http::prom_eval_error_response(error);
            assert_eq!(refusal.status(), StatusCode::SERVICE_UNAVAILABLE, "{query}");
            let told = axum::body::to_bytes(refusal.into_body(), usize::MAX).await?;
            let expected = json!({
                "status": "error",
                "errorType": "timeout",
                "error": "The query took longer than 30 seconds. Shorten the time range, add \
                          label matchers, or aggregate fewer series.",
            });
            assert_eq!(serde_json::from_slice::<Value>(&told)?, expected, "{query}");
        }
        Ok(())
    }

    /// The number a function or an aggregation takes may change with time.
    #[test]
    fn a_parameter_is_the_number_of_each_step() -> Result<(), Box<dyn std::error::Error>> {
        let flat = |instance: &str, value: f64| {
            let samples: Vec<(i64, f64)> = (0..5).map(|minute| (minute * 60, value)).collect();
            raw_series("m", instance, &samples)
        };
        let bucket = |bound: &str, count: f64| {
            let mut series = flat("", count);
            series.labels.insert("le".to_string(), bound.to_string());
            series
        };
        let growing: Vec<(i64, f64)> = (0..5).map(|minute| (minute * 60, minute as f64)).collect();
        let series = SeriesBySelector::named(
            [
                ("m", vec![flat("a", 1.0), flat("b", 2.0), flat("c", 3.0)]),
                ("n", vec![raw_series("n", "", &growing)]),
                ("buckets", vec![bucket("4", 8.0), bucket("+Inf", 8.0)]),
            ]
            .map(|(name, series)| (name.to_string(), series))
            .into(),
        );
        let steps: Vec<i64> = (0..5).map(|minute| START_MS + minute * MINUTE_MS).collect();
        let query_ms = (START_MS, START_MS + 4 * MINUTE_MS);
        for (query, expected) in [
            ("count(topk(scalar(n), m))", vec![1.0, 2.0, 3.0, 3.0]),
            ("count(bottomk(scalar(n), m))", vec![1.0, 2.0, 3.0, 3.0]),
            ("quantile(scalar(n) / 4, m)", vec![1.0, 1.5, 2.0, 2.5, 3.0]),
            (
                "histogram_quantile(scalar(n) / 4, buckets)",
                vec![0.0, 1.0, 2.0, 3.0, 4.0],
            ),
            (
                "sum(clamp_max(m, scalar(n)))",
                vec![0.0, 3.0, 5.0, 6.0, 6.0],
            ),
            (
                "max(quantile_over_time(scalar(n) / 4, n[2m]))",
                vec![0.0, 0.25, 1.5, 2.75, 4.0],
            ),
        ] {
            let chart = evaluate(query, &series, query_ms, |evaluation| {
                evaluation.over(&steps)
            })?;
            let values: Vec<Vec<f64>> = chart
                .iter()
                .map(|series| series.samples.iter().map(|sample| sample.value).collect())
                .collect();
            assert_eq!(values, [expected], "{query}");
        }
        Ok(())
    }

    /// Each step finds its samples from where those of the last were, and not by a walk through
    /// all there are: that would be a thousand million looks for each query here.
    #[test]
    fn the_steps_of_a_long_chart_find_their_samples_at_once(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let samples: Vec<(i64, f64)> = (0..100_000)
            .map(|place| (place * 15, place as f64))
            .collect();
        let series = vec![raw_series("m", "a", &samples)];
        let series = SeriesBySelector::named([("m".to_string(), series)].into());
        let end_ms = START_MS + 100_000 * 15_000;
        let steps: Vec<i64> = (0..11_000)
            .map(|step| end_ms - (10_999 - step) * 130_000)
            .collect();
        for query in ["m", "rate(m[5m])", "count_over_time(m[2m])", "m offset 1h"] {
            let started = std::time::Instant::now();
            let chart = evaluate(query, &series, (steps[0], end_ms), |evaluation| {
                evaluation.over(&steps)
            })?;
            assert_eq!(chart[0].samples.len(), 11_000, "{query}");
            let took = started.elapsed();
            assert!(took < Duration::from_secs(2), "{query} took {took:?}");
        }
        Ok(())
    }

    /// As deep as the parser lets an expression be, on a stack as small as a thread of the
    /// server's has.
    #[tokio::test]
    async fn the_deepest_expression_is_worked_out() -> Result<(), Box<dyn std::error::Error>> {
        let nested = |levels: usize, before: &str, after: &str| {
            format!("{}m{}", before.repeat(levels), after.repeat(levels))
        };
        for query in [
            nested(MAX_PROMQL_DEPTH - 1, "abs(", ")"),
            nested(MAX_PROMQL_DEPTH - 1, "sum by (instance) (", ")"),
            nested(MAX_PROMQL_DEPTH - 1, "clamp(", ", 0, 9)"),
            nested(MAX_PROMQL_DEPTH - 1, "m ^ ", ""),
            // An even number of them.
            nested(MAX_PROMQL_DEPTH - 2, "-", ""),
            // A function and a subquery are two levels.
            nested(MAX_PROMQL_DEPTH / 2 - 1, "max_over_time(", "[1m:1m])"),
        ] {
            let expr = parse_promql_rich(&query).map_err(|error| format!("{query}: {error}"))?;
            let series = vec![raw_series("m", "a", &[(0, 1.0)])];
            let series = SeriesBySelector::named([("m".to_string(), series)].into());
            let answer = work_out(move |time| {
                let query_ms = (START_MS, START_MS);
                Evaluation::of(&expr, &series, query_ms, time).at(START_MS)
            });
            let EvalValue::Vector(series) = answer.await? else {
                return Err(format!("{query} answers no vector").into());
            };
            assert_eq!(series[0].samples[0].value, 1.0, "{query}");
        }
        Ok(())
    }

    /// What writes labels looks at the clock itself: for each series it may have a hundred thousand
    /// labels to join, or a long value to match.
    #[test]
    fn what_writes_the_labels_of_series_ends_at_the_time_limit() -> Result<(), String> {
        let series = vec![raw_series("m", "a", &[(0, 1.0)])];
        let series = SeriesBySelector::named([("m".to_string(), series)].into());
        let sources = vec![r#""instance""#; 60_000].join(", ");
        for query in [
            format!(r#"label_join(m, "all", "", {sources})"#),
            r#"label_replace(m, "all", "$1", "instance", "(.*)")"#.to_string(),
        ] {
            let expr = parse_promql_rich(&query)?;
            let time = WorkTime::of(Duration::ZERO, Arc::default());
            let query_ms = (START_MS, START_MS);
            let answer = Evaluation::of(&expr, &series, query_ms, &time).at(START_MS);
            assert!(
                matches!(answer, Err(PromEvalError::Timeout(_))),
                "{query:.40}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_pattern_of_label_replace_has_a_hundred_groups_at_most(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut series = raw_series("m", "a", &[(0, 1.0)]);
        series.labels.insert("path".to_string(), "x".repeat(100));
        let series = SeriesBySelector::named([("m".to_string(), vec![series])].into());
        let asked = |groups: usize| {
            let pattern = "(x?)".repeat(groups);
            let query =
                format!(r#"label_replace(m, "instance", "last $100", "path", "{pattern}")"#);
            values_at(&query, &series, (START_MS, START_MS), START_MS)
        };
        assert_eq!(asked(100)?, [("last x".to_string(), 1.0)]);
        let refused = asked(101).map_err(|error| error.to_string());
        let expected = "in label_replace(): it has more than 100 groups";
        assert!(refused.is_err_and(|told| told.contains(expected)));
        Ok(())
    }

    #[test]
    fn the_labels_a_query_makes_have_a_limit() -> Result<(), Box<dyn std::error::Error>> {
        let of = |name: &str, instance: usize, path: String, points: i64| {
            let each_minute = (0..points).map(|minute| (minute * 60, minute as f64));
            let samples: Vec<(i64, f64)> = each_minute.collect();
            let mut series = raw_series(name, &instance.to_string(), &samples);
            series.labels.insert("env".to_string(), "prod".to_string());
            series.labels.insert("path".to_string(), path);
            series
        };
        let many = (0..200).map(|place| of("many", place, "x".repeat(1_000), 1));
        let one = of("one", 0, "x".repeat(1_000_000), 100);
        let series = SeriesBySelector::named(
            [
                ("many".to_string(), many.collect()),
                ("one".to_string(), vec![one]),
            ]
            .into(),
        );
        let steps: Vec<i64> = (0..100)
            .map(|minute| START_MS + minute * MINUTE_MS)
            .collect();
        let query_ms = (START_MS, START_MS + 99 * MINUTE_MS);
        let chart = |query: &str| {
            let chart = evaluate(query, &series, query_ms, |evaluation| {
                evaluation.over(&steps)
            });
            chart.map(|chart| chart.len())
        };

        for (query, found) in [
            (
                r#"label_replace(many, "short", "$1", "path", "(x{5}).*")"#,
                200,
            ),
            (r#"label_join(many, "at", "/", "env", "instance")"#, 200),
            (r#"count_values by (env) ("n", one)"#, 100),
            ("many * on (env) group_left (env) one", 200),
        ] {
            assert_eq!(chart(query)?, found, "{query}");
        }

        let copies = "$1".repeat(1_000);
        let sources = r#", "path""#.repeat(1_000);
        for query in [
            format!(r#"label_replace(many, "path", "{copies}", "path", "(.*)")"#),
            format!(r#"label_join(many, "path", ""{sources})"#),
            r#"count_values by (path) ("n", one)"#.to_string(),
            "many * on (env) group_left (path) one".to_string(),
        ] {
            let told = chart(&query).map_err(|error| error.to_string());
            let expected = "The labels this query makes are more than 64 MB of text.";
            assert!(
                told.is_err_and(|told| told.contains(expected)),
                "{query:.40}"
            );
        }
        Ok(())
    }

    #[test]
    fn two_series_with_the_same_labels_are_refused() -> Result<(), Box<dyn std::error::Error>> {
        let of = |name: &str, from: i64| {
            raw_series(name, "a", &[(from * 60, 1.0), (from * 60 + 60, 2.0)])
        };
        // The same name for both, as of a selector that picks two metrics.
        let series = SeriesBySelector::named(
            [
                ("both".to_string(), vec![of("a", 0), of("b", 0)]),
                ("later".to_string(), vec![of("a", 0), of("b", 9)]),
            ]
            .into(),
        );
        let steps: Vec<i64> = (0..12)
            .map(|minute| START_MS + minute * MINUTE_MS)
            .collect();
        let query_ms = (START_MS, START_MS + 11 * MINUTE_MS);
        let chart = |query: &str| {
            evaluate(query, &series, query_ms, |evaluation| {
                evaluation.over(&steps)
            })
        };
        assert_eq!(chart("both")?.len(), 2);
        let refused = chart("-both").map(|chart| chart.len());
        let told = refused.map_err(|error| error.to_string());
        let expected = r#"-both: two series in the result have the same labels ({instance="a"})"#;
        assert_eq!(told, Err(expected.to_string()));
        // One began when the other had ended: they are one series.
        let joined = chart("-last_over_time(later[1m])")?;
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].samples.len(), 4);
        Ok(())
    }

    #[test]
    fn vector_matching_is_parsed_with_every_modifier() {
        assert!(parse_promql("a + on(job) group_left(env, region) b").is_ok());
        assert!(parse_promql("a + ignoring(env) group_right() b").is_ok());
        assert!(parse_promql("a + on() group_left b").is_ok());
    }
}
