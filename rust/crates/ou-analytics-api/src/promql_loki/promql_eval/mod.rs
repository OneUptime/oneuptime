//! PromQL expression evaluator supporting ClickHouse and in-memory series sources,
//! OTLP staleness markers (`#11647`), `@` modifiers, subqueries, negative offsets,
//! typed `EvalValue::{Scalar, Vector, Matrix}`, and Prometheus 422 execution errors.

mod functions;
mod levels;
mod selector;

pub(in crate::promql_loki) use selector::{
    labels_signature, AggGroupMap, HistogramGroupMap, LogStreamMap, RawSeries,
};
pub use selector::{EvalSeries, SamplePoint};

use super::metric_sql::{MetricSource, ReadWindow, Reading};
use super::*;
use futures::future::BoxFuture;
use levels::Levels;
use ou_config::{TextRoom, TextTooLong};

/// Default Prometheus staleness lookback delta (5 minutes).
pub(in crate::promql_loki) const DEFAULT_PROMQL_LOOKBACK_MS: i64 = 5 * 60_000;
/// Default subquery step resolution (1 minute) when `[range:]` omits the step.
pub(in crate::promql_loki) const DEFAULT_SUBQUERY_STEP_MS: i64 = 60_000;
/// How much text the labels a query makes may have together, in MB.
const MADE_LABELS_MB: usize = 64;

/// Structured PromQL evaluation error mapping cleanly to Prometheus HTTP status codes:
/// - `BadData` -> HTTP 400 (`errorType: "bad_data"`)
/// - `Execution` -> HTTP 422 (`errorType: "execution"`)
/// - `Timeout` -> HTTP 504 (`errorType: "timeout"`)
/// - `Storage` -> a read ClickHouse refused or did not answer, as the telemetry routes answer it
/// - `Internal` -> HTTP 500 unexplained server failure
#[derive(Debug, thiserror::Error)]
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

/// The most samples a query may read or answer.
pub(in crate::promql_loki) const MAX_SAMPLES: usize = 5_000_000;

pub(in crate::promql_loki) fn too_many_samples() -> PromEvalError {
    PromEvalError::Execution(
        "The query needs more than 5,000,000 samples. Shorten the time range, add label \
         matchers, or use a larger step."
            .to_string(),
    )
}

impl From<TextTooLong> for PromEvalError {
    fn from(too_long: TextTooLong) -> Self {
        Self::Execution(format!(
            "The labels this query makes are {too_long}. Select fewer series, or let label_replace, \
             label_join, count_values or group_left write less."
        ))
    }
}

/// Typed PromQL evaluation value preserving Prometheus `resultType` (`scalar` / `vector` / `matrix`).
#[derive(Debug, Clone)]
pub(in crate::promql_loki) enum EvalValue {
    Scalar(Vec<SamplePoint>),
    Vector(Vec<EvalSeries>),
    Matrix(Vec<EvalSeries>),
    String,
}

/// Backing series source for PromQL evaluation (ClickHouse for Prometheus API, in-memory map for LogQL).
pub(in crate::promql_loki) enum PromDataSource<'a> {
    ClickHouse(MetricSource<'a>),
    InMemory(&'a BTreeMap<String, Vec<RawSeries>>),
}

/// Shared evaluation parameters across a PromQL instant or range query.
pub(in crate::promql_loki) struct EvalContext<'a> {
    pub(in crate::promql_loki) source: PromDataSource<'a>,
    pub(in crate::promql_loki) query_start_ms: i64,
    pub(in crate::promql_loki) query_end_ms: i64,
    pub(in crate::promql_loki) lookback_ms: i64,
    pub(in crate::promql_loki) default_subquery_step_ms: i64,
    /// The room left for labels the query makes. Those it reads do not count.
    pub(in crate::promql_loki) made_labels: TextRoom,
}

impl<'a> EvalContext<'a> {
    pub(in crate::promql_loki) fn clickhouse(
        state: &'a AnalyticsApiState,
        project_id: &'a str,
        service_filter: &'a TelemetryServiceFilter,
        query_start_ms: i64,
        query_end_ms: i64,
    ) -> Self {
        let source = MetricSource {
            store: state.into(),
            project_id,
            service_filter,
            origins: None,
        };
        Self::over(source, query_start_ms, query_end_ms)
    }

    /// The evaluation of a query over the metric points of `source`.
    pub(in crate::promql_loki) fn over(
        source: MetricSource<'a>,
        query_start_ms: i64,
        query_end_ms: i64,
    ) -> Self {
        Self {
            source: PromDataSource::ClickHouse(source),
            query_start_ms,
            query_end_ms,
            lookback_ms: DEFAULT_PROMQL_LOOKBACK_MS,
            default_subquery_step_ms: DEFAULT_SUBQUERY_STEP_MS,
            made_labels: TextRoom::of_megabytes(MADE_LABELS_MB),
        }
    }

    pub(in crate::promql_loki) fn in_memory(
        series: &'a BTreeMap<String, Vec<RawSeries>>,
        query_start_ms: i64,
        query_end_ms: i64,
        lookback_ms: i64,
    ) -> Self {
        Self {
            source: PromDataSource::InMemory(series),
            query_start_ms,
            query_end_ms,
            lookback_ms,
            default_subquery_step_ms: DEFAULT_SUBQUERY_STEP_MS,
            made_labels: TextRoom::of_megabytes(MADE_LABELS_MB),
        }
    }

    pub(in crate::promql_loki) fn resolve_at(&self, at: Option<AtModifier>, ts_ms: i64) -> i64 {
        match at {
            None => ts_ms,
            Some(AtModifier::Start) => self.query_start_ms,
            Some(AtModifier::End) => self.query_end_ms,
            Some(AtModifier::TimestampMs(fixed_ms)) => fixed_ms,
        }
    }

    async fn load_raw_series(
        &self,
        selector: &VectorSelector,
        fetch_start_ms: i64,
        fetch_end_ms: i64,
    ) -> Result<Vec<RawSeries>, PromEvalError> {
        match self.source {
            PromDataSource::ClickHouse(source) => {
                let window = ReadWindow {
                    start_ms: fetch_start_ms,
                    end_ms: fetch_end_ms,
                };
                let selected = source.select(selector, window, Reading::Points).await?;
                Ok(selected.series)
            }
            PromDataSource::InMemory(map) => {
                let key = selector.metric_name.as_deref().unwrap_or("");
                Ok(map.get(key).cloned().unwrap_or_default())
            }
        }
    }
}

/// One evaluation of an expression, and those of the expressions in it.
#[derive(Clone)]
pub(super) struct Evaluation<'a> {
    ctx: &'a EvalContext<'a>,
    levels: Levels<'a, Result<EvalValue, PromEvalError>>,
}

impl<'a> std::ops::Deref for Evaluation<'a> {
    type Target = EvalContext<'a>;

    fn deref(&self) -> &Self::Target {
        self.ctx
    }
}

impl<'a> Evaluation<'a> {
    /// The value of an expression in the one being evaluated.
    async fn value_of(
        &self,
        expr: &'a RichPromExpr,
        eval_timestamps_ms: &Arc<[i64]>,
    ) -> Result<EvalValue, PromEvalError> {
        let nested = evaluate(self.clone(), expr, Arc::clone(eval_timestamps_ms));
        self.levels.answer_of(nested).await
    }
}

pub(super) struct RangeWindows {
    pub(super) series: Vec<RawSeries>,
    pub(super) absent_labels: LabelMap,
    pub(super) step_windows: Vec<(i64, i64)>,
}

/// Evaluates either a `MatrixSelector` (`metric[5m]`) or a `Subquery` (`expr[30m:1m]`)
/// into per-step `(win_start, win_end]` windows over `RawSeries` so every range function
/// automatically supports both selectors and subqueries.
pub(super) async fn eval_range_windows<'a>(
    ctx: &Evaluation<'a>,
    expr: &'a RichPromExpr,
    eval_timestamps_ms: &[i64],
    fn_name: &str,
) -> Result<RangeWindows, PromEvalError> {
    match expr {
        RichPromExpr::MatrixSelector { selector, range_ms } => {
            let step_windows: Vec<(i64, i64)> = eval_timestamps_ms
                .iter()
                .map(|&ts| {
                    let at_ms = ctx.resolve_at(selector.at, ts);
                    let ref_ms = at_ms.saturating_sub(selector.selector.offset_ms);
                    (ref_ms.saturating_sub(*range_ms), ref_ms)
                })
                .collect();
            let min_start = step_windows
                .iter()
                .map(|(s, _)| *s)
                .min()
                .unwrap_or(ctx.query_start_ms);
            let max_end = step_windows
                .iter()
                .map(|(_, e)| *e)
                .max()
                .unwrap_or(ctx.query_end_ms);
            let raw = ctx
                .load_raw_series(&selector.selector, min_start, max_end)
                .await?;
            Ok(RangeWindows {
                series: raw,
                absent_labels: absent_labels_from_selector(&selector.selector),
                step_windows,
            })
        }
        RichPromExpr::Subquery {
            expr: inner,
            range_ms,
            step_ms,
            offset_ms,
            at,
        } => {
            let eff_step = step_ms.unwrap_or(ctx.default_subquery_step_ms).max(1);
            let step_windows: Vec<(i64, i64)> = eval_timestamps_ms
                .iter()
                .map(|&ts| {
                    let ref_ms = ctx.resolve_at(*at, ts).saturating_sub(*offset_ms);
                    (ref_ms.saturating_sub(*range_ms), ref_ms)
                })
                .collect();
            let mut grid: BTreeSet<i64> = BTreeSet::new();
            for &(win_start, win_end) in &step_windows {
                let mut cur = win_start.div_euclid(eff_step).saturating_mul(eff_step);
                if cur <= win_start {
                    cur = cur.saturating_add(eff_step);
                }
                while cur <= win_end {
                    grid.insert(cur);
                    if grid.len() > PROMQL_MAX_RANGE_STEPS {
                        return Err(PromEvalError::Execution(
                            "subquery exceeded maximum resolution of 11,000 evaluation steps"
                                .to_string(),
                        ));
                    }
                    let Some(next) = cur.checked_add(eff_step) else {
                        break;
                    };
                    cur = next;
                }
            }
            let grid: Arc<[i64]> = grid.into_iter().collect();
            if grid.is_empty() {
                return Ok(RangeWindows {
                    series: Vec::new(),
                    absent_labels: BTreeMap::new(),
                    step_windows,
                });
            }
            let inner_val = ctx.value_of(inner, &grid).await?;
            let EvalValue::Vector(vec_series) = inner_val else {
                return Err(PromEvalError::BadData(
                    "a subquery needs an instant vector expression inside it".to_string(),
                ));
            };
            let raw = vec_series
                .into_iter()
                .map(|s| RawSeries {
                    labels: s.labels,
                    samples: s.samples,
                    stale_timestamps_ms: Vec::new(),
                    is_delta: false,
                })
                .collect();
            Ok(RangeWindows {
                series: raw,
                absent_labels: BTreeMap::new(),
                step_windows,
            })
        }
        _ => Err(PromEvalError::BadData(format!(
            "{fn_name}() expects a range vector selector or subquery such as metric[5m]"
        ))),
    }
}

pub(super) async fn eval_scalar_arg<'a>(
    ctx: &Evaluation<'a>,
    expr: &'a RichPromExpr,
    eval_timestamps_ms: &Arc<[i64]>,
    fn_name: &str,
    arg_pos: usize,
) -> Result<Vec<SamplePoint>, PromEvalError> {
    match ctx.value_of(expr, eval_timestamps_ms).await? {
        EvalValue::Scalar(pts) => Ok(pts),
        _ => Err(PromEvalError::BadData(format!(
            "{fn_name}() argument {arg_pos} must be a scalar number"
        ))),
    }
}

pub(super) async fn eval_vector_arg<'a>(
    ctx: &Evaluation<'a>,
    expr: &'a RichPromExpr,
    eval_timestamps_ms: &Arc<[i64]>,
    fn_name: &str,
    arg_pos: usize,
) -> Result<Vec<EvalSeries>, PromEvalError> {
    match ctx.value_of(expr, eval_timestamps_ms).await? {
        EvalValue::Vector(v) => Ok(v),
        _ => Err(PromEvalError::BadData(format!(
            "{fn_name}() argument {arg_pos} must be an instant vector"
        ))),
    }
}

pub(super) fn eval_string_arg(
    expr: &RichPromExpr,
    fn_name: &str,
    arg_pos: usize,
) -> Result<String, PromEvalError> {
    match expr {
        RichPromExpr::String(s) => Ok(s.clone()),
        _ => Err(PromEvalError::BadData(format!(
            "{fn_name}() argument {arg_pos} must be a string"
        ))),
    }
}

/// Evaluates a `RichPromExpr` at `eval_timestamps_ms` returning its typed `EvalValue`
/// (`Scalar`, `Vector`, `Matrix`, or `String`).
pub(in crate::promql_loki) async fn eval_rich_prom_expr(
    ctx: &EvalContext<'_>,
    expr: &RichPromExpr,
    eval_timestamps_ms: &[i64],
) -> Result<EvalValue, PromEvalError> {
    let levels = Levels::new();
    let evaluation = Evaluation {
        ctx,
        levels: levels.clone(),
    };
    let outermost = evaluate(evaluation, expr, eval_timestamps_ms.into());
    levels.run(outermost).await
}

fn evaluate<'a>(
    ctx: Evaluation<'a>,
    expr: &'a RichPromExpr,
    eval_timestamps_ms: Arc<[i64]>,
) -> BoxFuture<'a, Result<EvalValue, PromEvalError>> {
    Box::pin(async move {
        let (ctx, eval_timestamps_ms) = (&ctx, &eval_timestamps_ms);
        match expr {
            RichPromExpr::Number(n) => Ok(EvalValue::Scalar(
                eval_timestamps_ms
                    .iter()
                    .map(|&ts| SamplePoint {
                        ts_ms: ts,
                        value: *n,
                    })
                    .collect(),
            )),
            RichPromExpr::String(_) => Ok(EvalValue::String),
            RichPromExpr::VectorSelector(vs) => {
                let ref_times: Vec<i64> = eval_timestamps_ms
                    .iter()
                    .map(|&ts| {
                        let at_ms = ctx.resolve_at(vs.at, ts);
                        at_ms.saturating_sub(vs.selector.offset_ms)
                    })
                    .collect();
                let min_ref = ref_times
                    .iter()
                    .copied()
                    .min()
                    .unwrap_or(ctx.query_start_ms);
                let max_ref = ref_times.iter().copied().max().unwrap_or(ctx.query_end_ms);
                let raw = ctx
                    .load_raw_series(
                        &vs.selector,
                        min_ref.saturating_sub(ctx.lookback_ms),
                        max_ref,
                    )
                    .await?;
                let mut result = Vec::new();
                for s in raw {
                    let mut pts = Vec::new();
                    for (&ts, &ref_ms) in eval_timestamps_ms.iter().zip(ref_times.iter()) {
                        let oldest_ms = ref_ms.saturating_sub(ctx.lookback_ms);
                        let Some(p) = s
                            .samples
                            .iter()
                            .rev()
                            .find(|p| p.ts_ms <= ref_ms && p.ts_ms > oldest_ms)
                        else {
                            continue;
                        };
                        // OTLP staleness marker (`#11647`): if a stale marker arrived at or
                        // after the latest recorded sample and at or before `ref_ms`, the
                        // series is stale and emits no sample.
                        let is_stale = s
                            .stale_timestamps_ms
                            .iter()
                            .rev()
                            .find(|&&st| st <= ref_ms)
                            .is_some_and(|&st| st >= p.ts_ms);
                        if is_stale {
                            continue;
                        }
                        pts.push(SamplePoint {
                            ts_ms: ts,
                            value: p.value,
                        });
                    }
                    if !pts.is_empty() {
                        result.push(EvalSeries {
                            labels: s.labels,
                            samples: pts,
                        });
                    }
                }
                Ok(EvalValue::Vector(result))
            }
            RichPromExpr::MatrixSelector { .. } | RichPromExpr::Subquery { .. } => {
                let RangeWindows {
                    series: raw,
                    step_windows,
                    ..
                } = eval_range_windows(ctx, expr, eval_timestamps_ms, "matrix").await?;
                // Return all samples inside the evaluated window(s) preserving each sample's
                // own timestamp (for instant query `resultType: "matrix"`).
                let (win_start, win_end) = step_windows
                    .last()
                    .copied()
                    .unwrap_or((ctx.query_start_ms, ctx.query_end_ms));
                let out: Vec<EvalSeries> = raw
                    .into_iter()
                    .filter_map(|s| {
                        let pts: Vec<SamplePoint> = s
                            .samples
                            .into_iter()
                            .filter(|p| p.ts_ms > win_start && p.ts_ms <= win_end)
                            .collect();
                        (!pts.is_empty()).then_some(EvalSeries {
                            labels: s.labels,
                            samples: pts,
                        })
                    })
                    .collect();
                Ok(EvalValue::Matrix(out))
            }
            RichPromExpr::UnaryNeg(inner) => match ctx.value_of(inner, eval_timestamps_ms).await? {
                EvalValue::Scalar(mut pts) => {
                    for p in &mut pts {
                        p.value = -p.value;
                    }
                    Ok(EvalValue::Scalar(pts))
                }
                EvalValue::Vector(mut series) => {
                    for s in &mut series {
                        s.labels.remove("__name__");
                        for p in &mut s.samples {
                            p.value = -p.value;
                        }
                    }
                    Ok(EvalValue::Vector(series))
                }
                _ => Err(PromEvalError::BadData(
                    "unary '-' works on a number or an instant vector".to_string(),
                )),
            },
            RichPromExpr::Binary {
                op,
                return_bool,
                matching,
                lhs,
                rhs,
            } => {
                let lhs_val = ctx.value_of(lhs, eval_timestamps_ms).await?;
                let rhs_val = ctx.value_of(rhs, eval_timestamps_ms).await?;
                let (left_series, lhs_is_scalar) = match lhs_val {
                    EvalValue::Scalar(pts) => (
                        vec![EvalSeries {
                            labels: BTreeMap::new(),
                            samples: pts,
                        }],
                        true,
                    ),
                    EvalValue::Vector(v) => (v, false),
                    _ => {
                        return Err(PromEvalError::BadData(
                            "binary operator operands must be numbers or instant vectors"
                                .to_string(),
                        ));
                    }
                };
                let (right_series, rhs_is_scalar) = match rhs_val {
                    EvalValue::Scalar(pts) => (
                        vec![EvalSeries {
                            labels: BTreeMap::new(),
                            samples: pts,
                        }],
                        true,
                    ),
                    EvalValue::Vector(v) => (v, false),
                    _ => {
                        return Err(PromEvalError::BadData(
                            "binary operator operands must be numbers or instant vectors"
                                .to_string(),
                        ));
                    }
                };
                if matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Unless)
                    && (lhs_is_scalar || rhs_is_scalar)
                {
                    return Err(PromEvalError::BadData(
                        "set operators (and, or, unless) require two instant vectors".to_string(),
                    ));
                }
                let included =
                    included_label_bytes(matching.as_deref(), &left_series, &right_series);
                ctx.made_labels.take(included)?;
                let result = eval_binary_op_checked(
                    *op,
                    *return_bool,
                    matching.as_deref(),
                    left_series,
                    lhs_is_scalar,
                    right_series,
                    rhs_is_scalar,
                )?;
                if lhs_is_scalar && rhs_is_scalar {
                    let pts = result
                        .into_iter()
                        .next()
                        .map(|s| s.samples)
                        .unwrap_or_default();
                    Ok(EvalValue::Scalar(pts))
                } else {
                    Ok(EvalValue::Vector(result))
                }
            }
            RichPromExpr::Aggregation {
                op,
                grouping,
                param,
                expr,
            } => {
                let EvalValue::Vector(input) = ctx.value_of(expr, eval_timestamps_ms).await? else {
                    return Err(PromEvalError::BadData(format!(
                        "{op:?}(...) requires an instant vector expression"
                    )));
                };
                let eval_param = match param.as_deref() {
                    None => None,
                    Some(p_expr) if *op == PromAggOp::CountValues => {
                        let s = eval_string_arg(p_expr, "count_values", 1)?;
                        Some(PromExpr::String(s))
                    }
                    Some(p_expr) => {
                        let pts =
                            eval_scalar_arg(ctx, p_expr, eval_timestamps_ms, "aggregation", 1)
                                .await?;
                        Some(PromExpr::Number(
                            pts.first().map(|p| p.value).unwrap_or(f64::NAN),
                        ))
                    }
                };
                let result = eval_aggregation(
                    *op,
                    grouping.as_ref(),
                    eval_param.as_ref(),
                    input,
                    &ctx.made_labels,
                )?;
                Ok(EvalValue::Vector(result))
            }
            RichPromExpr::Call { name, args } => {
                functions::eval_rich_call(ctx, name, args, eval_timestamps_ms).await
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A series of `name` with a point every minute from the first one on.
    fn series_of(name: &str, instance: usize, path: String, points: i64) -> RawSeries {
        let labels = [
            ("__name__", name.to_string()),
            ("env", "prod".to_string()),
            ("instance", instance.to_string()),
            ("path", path),
        ];
        RawSeries {
            labels: labels.map(|(name, value)| (name.to_string(), value)).into(),
            samples: (0..points)
                .map(|minute| SamplePoint {
                    ts_ms: minute * 60_000,
                    value: minute as f64,
                })
                .collect(),
            stale_timestamps_ms: Vec::new(),
            is_delta: false,
        }
    }

    #[tokio::test]
    async fn the_labels_a_query_makes_have_a_limit() -> Result<(), Box<dyn std::error::Error>> {
        let many = (0..200).map(|n| series_of("many", n, "x".repeat(1_000), 1));
        let one = series_of("one", 0, "x".repeat(1_000_000), 100);
        let map = BTreeMap::from([
            ("many".to_string(), many.collect::<Vec<_>>()),
            ("one".to_string(), vec![one]),
        ]);
        let steps: Vec<i64> = (0..100).map(|minute| minute * 60_000).collect();
        let last = 99 * 60_000;
        let context = || EvalContext::in_memory(&map, 0, last, DEFAULT_PROMQL_LOOKBACK_MS);

        for (query, series) in [
            (
                r#"label_replace(many, "short", "$1", "path", "(x{5}).*")"#,
                200,
            ),
            (r#"label_join(many, "at", "/", "env", "instance")"#, 200),
            (r#"count_values by (env) ("n", one)"#, 100),
            ("many * on (env) group_left (env) one", 200),
        ] {
            let answer = eval_rich_prom_expr(&context(), &parse_promql_rich(query)?, &steps).await;
            let Ok(EvalValue::Vector(answer)) = answer else {
                return Err(format!("{query} is not answered").into());
            };
            assert_eq!(answer.len(), series, "{query}");
        }

        let copies = "$1".repeat(1_000);
        let sources = r#", "path""#.repeat(1_000);
        for query in [
            format!(r#"label_replace(many, "path", "{copies}", "path", "(.*)")"#),
            format!(r#"label_join(many, "path", ""{sources})"#),
            r#"count_values by (path) ("n", one)"#.to_string(),
            "many * on (env) group_left (path) one".to_string(),
        ] {
            let answer = eval_rich_prom_expr(&context(), &parse_promql_rich(&query)?, &steps).await;
            let Err(PromEvalError::Execution(said)) = answer else {
                return Err(format!("{query:.40} is answered").into());
            };
            let expected = "The labels this query makes are more than 64 MB of text.";
            assert!(said.starts_with(expected), "{said}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn rich_eval_supports_stale_markers_subqueries_at_modifier_and_all_new_functions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Minute-aligned base timestamp (`1_700_000_040 % 60 == 0`).
        let base_ms: i64 = 1_700_000_040_000;
        let mut map = BTreeMap::new();
        map.insert(
            "m".to_string(),
            vec![
                RawSeries {
                    labels: BTreeMap::from([
                        ("__name__".into(), "m".into()),
                        ("instance".into(), "pod-10".into()),
                    ]),
                    samples: vec![
                        SamplePoint {
                            ts_ms: base_ms,
                            value: 10.0,
                        },
                        SamplePoint {
                            ts_ms: base_ms + 60_000,
                            value: 20.0,
                        },
                        SamplePoint {
                            ts_ms: base_ms + 120_000,
                            value: 30.0,
                        },
                    ],
                    stale_timestamps_ms: vec![base_ms + 150_000],
                    is_delta: false,
                },
                RawSeries {
                    labels: BTreeMap::from([
                        ("__name__".into(), "m".into()),
                        ("instance".into(), "pod-2".into()),
                    ]),
                    samples: vec![
                        SamplePoint {
                            ts_ms: base_ms,
                            value: 1.0,
                        },
                        SamplePoint {
                            ts_ms: base_ms + 60_000,
                            value: 2.0,
                        },
                        SamplePoint {
                            ts_ms: base_ms + 120_000,
                            value: 3.0,
                        },
                    ],
                    stale_timestamps_ms: vec![],
                    is_delta: false,
                },
            ],
        );

        let ctx =
            EvalContext::in_memory(&map, base_ms, base_ms + 180_000, DEFAULT_PROMQL_LOOKBACK_MS);

        // 1. Stale marker at base+150s suppresses pod-10 at base+180s!
        let expr_m = parse_promql_rich("m")?;
        let EvalValue::Vector(at_180) =
            eval_rich_prom_expr(&ctx, &expr_m, &[base_ms + 180_000]).await?
        else {
            return Err("expected vector".into());
        };
        assert_eq!(at_180.len(), 1);
        assert_eq!(
            at_180[0].labels.get("instance").map(String::as_str),
            Some("pod-2")
        );

        // 2. `@ start()` pins evaluation to query_start_ms (base_ms) where pod-10 == 10!
        let expr_at = parse_promql_rich("m @ start()")?;
        let EvalValue::Vector(at_start) =
            eval_rich_prom_expr(&ctx, &expr_at, &[base_ms + 180_000]).await?
        else {
            return Err("expected vector".into());
        };
        assert_eq!(at_start.len(), 2);

        // 3. Negative offset looks forward (`m offset -1m` at t=0 reads t=+60s -> 20 and 2)
        let expr_neg = parse_promql_rich("m offset -1m")?;
        let EvalValue::Vector(neg_res) = eval_rich_prom_expr(&ctx, &expr_neg, &[base_ms]).await?
        else {
            return Err("expected vector".into());
        };
        assert_eq!(neg_res.len(), 2);
        assert!(neg_res
            .iter()
            .any(|s| (s.samples[0].value - 20.0).abs() < 1e-6));

        // 4. Subquery `max_over_time((m * 2)[2m:1m])` at t=120s -> pod-10 = 60, pod-2 = 6
        let expr_sub = parse_promql_rich("max_over_time((m * 2)[2m:1m])")?;
        let EvalValue::Vector(sub_res) =
            eval_rich_prom_expr(&ctx, &expr_sub, &[base_ms + 120_000]).await?
        else {
            return Err("expected vector".into());
        };
        assert!(sub_res
            .iter()
            .any(|s| (s.samples[0].value - 60.0).abs() < 1e-6));

        // 5. vector(time()), pi(), trig/deg/rad, day_of_year, days_in_month, mad_over_time, present_over_time, holt_winters, sort_by_label
        let EvalValue::Scalar(pi_pts) =
            eval_rich_prom_expr(&ctx, &parse_promql_rich("pi()")?, &[base_ms]).await?
        else {
            return Err("pi() must return scalar".into());
        };
        assert!((pi_pts[0].value - std::f64::consts::PI).abs() < 1e-12);

        let EvalValue::Vector(vt) =
            eval_rich_prom_expr(&ctx, &parse_promql_rich("vector(time())")?, &[base_ms]).await?
        else {
            return Err("vector(time()) must return vector".into());
        };
        assert!((vt[0].samples[0].value - (base_ms as f64 / 1000.0)).abs() < 1e-6);

        let EvalValue::Vector(sorted) = eval_rich_prom_expr(
            &ctx,
            &parse_promql_rich(r#"sort_by_label(m, "instance")"#)?,
            &[base_ms + 120_000],
        )
        .await?
        else {
            return Err("expected vector".into());
        };
        assert_eq!(
            sorted[0].labels.get("instance").map(String::as_str),
            Some("pod-2")
        );
        assert_eq!(
            sorted[1].labels.get("instance").map(String::as_str),
            Some("pod-10")
        );

        // 6. holt_winters with invalid smoothing factor returns Execution (422)!
        let hw_err = eval_rich_prom_expr(
            &ctx,
            &parse_promql_rich("holt_winters(m[3m], 1.5, 0.5)")?,
            &[base_ms + 120_000],
        )
        .await;
        assert!(matches!(hw_err, Err(PromEvalError::Execution(_))));

        // Valid holt_winters / double_exponential_smoothing / mad_over_time / present_over_time
        for q in [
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
            let res =
                eval_rich_prom_expr(&ctx, &parse_promql_rich(q)?, &[base_ms + 120_000]).await?;
            assert!(matches!(res, EvalValue::Vector(_)), "{q}");
        }
        Ok(())
    }

    /// A range and an offset may reach further than a time can say.
    #[tokio::test]
    async fn a_range_longer_than_all_times_reads_what_there_is(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let at_ms: i64 = 1_700_000_040_000;
        let series = RawSeries {
            labels: LabelMap::new(),
            samples: vec![SamplePoint {
                ts_ms: at_ms,
                value: 3.0,
            }],
            stale_timestamps_ms: Vec::new(),
            is_delta: false,
        };
        let map = BTreeMap::from([("m".to_string(), vec![series])]);
        let ctx = EvalContext::in_memory(&map, at_ms, at_ms, DEFAULT_PROMQL_LOOKBACK_MS);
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
        ] {
            let answer = eval_rich_prom_expr(&ctx, &parse_promql_rich(query)?, &[at_ms]).await?;
            let EvalValue::Vector(series) = answer else {
                return Err(format!("{query}: expected a vector").into());
            };
            assert_eq!(series.len(), found, "{query}");
        }
        Ok(())
    }

    /// The numbers are those of the Node server's evaluator, which are Prometheus' own.
    #[tokio::test]
    async fn a_change_is_carried_on_to_the_edges_of_its_range_as_prometheus_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const HOUR_MS: i64 = 3_600_000;
        // Aligned to a minute, like the steps of a subquery.
        let start_ms: i64 = 1_700_000_040_000;
        let end_ms = start_ms + HOUR_MS;
        // A value a minute, up to the end of the hour.
        let each_minute = |values: &[f64]| -> Vec<(i64, f64)> {
            let minutes_ago = (0..60).rev().skip(60 - values.len());
            minutes_ago
                .zip(values)
                .map(|(minutes, value)| (HOUR_MS / 1000 - minutes * 60, *value))
                .collect()
        };
        let map: BTreeMap<String, Vec<RawSeries>> = [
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
        ]
        .into_iter()
        .map(|(name, samples)| {
            let samples = samples
                .into_iter()
                .map(|(second, value)| SamplePoint {
                    ts_ms: start_ms + second * 1000,
                    value,
                })
                .collect();
            let series = RawSeries {
                labels: BTreeMap::new(),
                samples,
                stale_timestamps_ms: Vec::new(),
                is_delta: false,
            };
            (name.to_string(), vec![series])
        })
        .collect();
        let ctx = EvalContext::in_memory(&map, end_ms, end_ms, DEFAULT_PROMQL_LOOKBACK_MS);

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
            let EvalValue::Vector(answer) =
                eval_rich_prom_expr(&ctx, &parse_promql_rich(query)?, &[end_ms]).await?
            else {
                return Err(format!("{query} answers no vector").into());
            };
            let value = answer.first().map(|series| series.samples[0].value);
            let is_expected = match (value, expected) {
                (Some(value), Some(expected)) => (value - expected).abs() < 1e-9,
                (value, expected) => value == expected,
            };
            assert!(is_expected, "{query}: {value:?}, not {expected:?}");
        }
        Ok(())
    }

    #[test]
    fn vector_matching_is_parsed_with_every_modifier() {
        assert!(parse_promql("a + on(job) group_left(env, region) b").is_ok());
        assert!(parse_promql("a + ignoring(env) group_right() b").is_ok());
        assert!(parse_promql("a + on() group_left b").is_ok());
    }
}
