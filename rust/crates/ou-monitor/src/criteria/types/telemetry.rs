use super::*;
use crate::history::OverTimeType;
use crate::packed_series::unpacked;
use ou_model_hooks::monitor_steps::metric_names::{unknown_query, UnknownQuery};
use serde_json::json;

pub(crate) mod compared;

// ============================================================================
// 11. Telemetry & Infrastructure Monitors
// ============================================================================

mod not_returned;

use not_returned::why_not_returned;
pub(crate) use not_returned::{NotReturned, NOT_RETURNED};

/// Default forecast look-ahead horizon (`CriteriaFilter.DEFAULT_FORECAST_HORIZON_IN_HOURS`, 7 days).
pub(crate) const DEFAULT_FORECAST_HORIZON_IN_HOURS: f64 = 168.0;
/// Default percentile for `EvaluateOverTimeType.Percentile` (`CompareCriteria.ts`).
pub(crate) const DEFAULT_PERCENTILE: f64 = 95.0;

/// Whether a condition compares with what is normal.
pub(crate) fn is_anomaly_filter_type(ft: &str) -> bool {
    matches!(
        ft,
        extra_filter_type::ANOMALOUSLY_HIGH
            | extra_filter_type::ANOMALOUSLY_LOW
            | extra_filter_type::ANOMALOUS
    )
}

pub(crate) fn is_forecast_filter_type(ft: &str) -> bool {
    matches!(
        ft,
        extra_filter_type::FORECAST_ABOVE | extra_filter_type::FORECAST_BELOW
    )
}

/// The count of a Logs or Traces check, by its threshold or by what is normal for it.
fn judge_count(
    counted: Counted,
    count: f64,
    response: &Value,
    filter: &Map<String, Value>,
) -> CheckJudgement {
    let ft = text_of(filter, "filterType");
    if is_anomaly_filter_type(ft) {
        return judge_count_anomaly(counted, count, response, filter);
    }
    let check_on = text_of(filter, "checkOn");
    cmp_num(check_on, Some(count), parse_float(filter.get("value")), ft).into()
}

pub(super) fn judge_log_filter(response: &Value, filter: &Map<String, Value>) -> CheckJudgement {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::LOG_COUNT {
        tracing::warn!(
            monitor_type = monitor_type::LOGS,
            check_on,
            "unrecognized log monitor filter"
        );
        return None.into();
    }
    let count = response
        .get("logCount")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let counted = Counted {
        subject: "Log count",
        per_minute: "logs/min",
    };
    judge_count(counted, count, response, filter)
}

pub(super) fn judge_trace_filter(response: &Value, filter: &Map<String, Value>) -> CheckJudgement {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::SPAN_COUNT {
        tracing::warn!(
            monitor_type = monitor_type::TRACES,
            check_on,
            "unrecognized trace monitor filter"
        );
        return None.into();
    }
    let count = response
        .get("spanCount")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let counted = Counted {
        subject: "Span count",
        per_minute: "spans/min",
    };
    judge_count(counted, count, response, filter)
}

/// Whether a group that sent no span meets the condition, such as "fewer than 1": a monitor that
/// asks for that is judged on the groups that went silent too.
pub(crate) fn is_met_without_spans(filter: &Map<String, Value>) -> bool {
    text_of(filter, "checkOn") == extra_check_on::SPAN_COUNT
        && judge_trace_filter(&json!({ "spanCount": 0 }), filter).is_met
}

pub(super) fn judge_exception_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> CheckJudgement {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let val = match check_on {
        extra_check_on::EXCEPTION_COUNT => response
            .get("exceptionCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::NEW_EXCEPTION_COUNT => response
            .get("newExceptionCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::REGRESSED_EXCEPTION_COUNT => response
            .get("regressedExceptionCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::EXCEPTION_INCREASE_PERCENT => response
            .get("exceptionCountIncreasePercent")
            .and_then(Value::as_f64),
        extra_check_on::SESSIONS_WITH_EXCEPTIONS_PERCENT => response
            .get("sessionsWithExceptionsPercent")
            .and_then(Value::as_f64),
        extra_check_on::SESSION_COUNT => response
            .get("sessionCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::INSTALLS_WITH_EXCEPTIONS_PERCENT => response
            .get("installsWithExceptionsPercent")
            .and_then(Value::as_f64),
        extra_check_on::INSTALL_COUNT => response
            .get("installCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        other => {
            tracing::warn!(
                monitor_type = monitor_type::EXCEPTIONS,
                check_on = other,
                "unrecognized exception monitor filter"
            );
            None
        }
    };
    if check_on == extra_check_on::EXCEPTION_COUNT && is_anomaly_filter_type(ft) {
        return judge_exception_anomaly(val.unwrap_or(0.0), response, filter);
    }
    cmp_num(check_on, val, parse_float(filter.get("value")), ft).into()
}

pub(super) fn judge_profile_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<EvaluationText> {
    let check_on = text_of(filter, "checkOn");
    let ft = text_of(filter, "filterType");
    let threshold = parse_float(filter.get("value"));
    match check_on {
        extra_check_on::PROFILE_COUNT => cmp_num(
            check_on,
            Some(
                response
                    .get("profileCount")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
            ),
            threshold,
            ft,
        ),
        extra_check_on::PROFILE_FUNCTION_SHARE => {
            let sample_count = response
                .pointer("/functionShare/windowSampleCount")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if sample_count <= 0.0 {
                return None;
            }
            let share = response
                .pointer("/functionShare/sharePercent")
                .and_then(Value::as_f64);
            let found = cmp_num(check_on, share, threshold, ft)?;
            Some(profiles::share_found(response, found))
        }
        _ => None,
    }
}

pub(super) fn judge_security_events_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<EvaluationText> {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::SECURITY_EVENT_COUNT {
        return None;
    }
    let count = response
        .get("securityEventCount")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    cmp_num(
        check_on,
        Some(count),
        parse_float(filter.get("value")),
        text_of(filter, "filterType"),
    )
}

pub(super) fn judge_llm_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<EvaluationText> {
    let check_on = text_of(filter, "checkOn");
    let val = match check_on {
        extra_check_on::LLM_BAD_ANSWER_PERCENT => response
            .get("llmBadAnswerPercent")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::LLM_BAD_ANSWER_COUNT => response
            .get("llmBadAnswerCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        extra_check_on::LLM_ANSWER_COUNT => response
            .get("llmAnswerCount")
            .and_then(Value::as_f64)
            .or(Some(0.0)),
        _ => None,
    };
    cmp_num(
        check_on,
        val,
        parse_float(filter.get("value")),
        text_of(filter, "filterType"),
    )
}

/// The query or formula of a check that a criteria's metric alias names, or the first query when
/// it names none of them (`MetricMonitorCriteria.resolveAlias`, `buildContext`).
#[derive(Debug, Default)]
pub(super) struct MetricAliasMeta {
    pub(super) index: Option<usize>,
    pub(super) is_formula: bool,
    /// The metric of a query; a formula has none of its own.
    pub(super) metric_name: Option<String>,
    pub(super) legend_unit: Option<String>,
    pub(super) native_unit: Option<String>,
    pub(super) query_aggregation_type: Option<String>,
    /// The formula itself, and what its owner called it or the query.
    expression: Option<String>,
    title: Option<String>,
}

impl MetricAliasMeta {
    /// The metric a sentence is about, by its own name.
    pub(super) fn name(&self) -> &str {
        let name = self.metric_name.as_deref().or(self.expression.as_deref());
        name.or(self.title.as_deref()).unwrap_or("Metric")
    }

    /// The metric a sentence is about, as its owner calls it.
    fn display_name(&self) -> &str {
        self.title.as_deref().unwrap_or_else(|| self.name())
    }

    /// The unit its values are in: the one its query or formula names, or the metric's own.
    pub(super) fn unit(&self) -> Option<&str> {
        self.legend_unit.as_deref().or(self.native_unit.as_deref())
    }

    /// How a sentence writes its values in `unit`. The name of a formula says nothing of them.
    pub(super) fn number_style<'a>(&'a self, unit: Option<&'a str>) -> NumberStyle<'a> {
        NumberStyle {
            unit,
            metric_name: (!self.is_formula).then(|| self.name()),
        }
    }
}

pub(super) fn resolve_metric_alias_meta(response: &Value, alias: Option<&str>) -> MetricAliasMeta {
    let configs = |pointer| response.pointer(pointer).and_then(Value::as_array);
    let queries = configs("/metricViewConfig/queryConfigs").map_or(&[][..], Vec::as_slice);
    let formulas = configs("/metricViewConfig/formulaConfigs").map_or(&[][..], Vec::as_slice);
    let results = array_at(response, "metricResult");
    let wanted = alias.map(|alias| alias.trim().trim_start_matches('$'));
    let is_wanted = |variable: Option<&Value>| {
        let variable = variable.and_then(Value::as_str);
        variable.zip(wanted).is_some_and(|(variable, wanted)| {
            let variable = variable.trim().trim_start_matches('$');
            variable.eq_ignore_ascii_case(wanted)
        })
    };
    let place_in = |configs: &[Value]| {
        configs
            .iter()
            .map(|config| config.pointer("/metricAliasData/metricVariable"))
            .position(is_wanted)
    };

    let query = match wanted {
        Some(_) => place_in(queries),
        None => (!queries.is_empty()).then_some(0),
    };
    let formula = place_in(formulas).filter(|_| query.is_none());
    let index = query
        .or(formula.map(|formula| queries.len() + formula))
        .or_else(|| {
            results
                .iter()
                .position(|result| is_wanted(result.get("alias")))
        });
    let text_at = |config: Option<&Value>, pointer: &str| {
        let text = config?.pointer(pointer)?.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    };
    if let Some(formula) = formula {
        let formula = formulas.get(formula);
        return MetricAliasMeta {
            index,
            is_formula: true,
            legend_unit: text_at(formula, "/metricAliasData/legendUnit"),
            expression: text_at(formula, "/metricFormulaData/metricFormula"),
            title: text_at(formula, "/metricAliasData/title"),
            ..MetricAliasMeta::default()
        };
    }
    let query = queries.get(index.unwrap_or(0));
    let metric_name = text_at(query, "/metricQueryData/filterData/metricName");
    let native_unit = metric_name.as_deref().and_then(|name| {
        let units = response.get("nativeUnitsByMetricName");
        text_at(units?.get(name.to_lowercase()), "")
    });
    MetricAliasMeta {
        index,
        is_formula: false,
        legend_unit: text_at(query, "/metricAliasData/legendUnit"),
        native_unit,
        query_aggregation_type: text_at(query, "/metricQueryData/filterData/aggegationType")
            .or_else(|| text_at(query, "/metricQueryData/filterData/aggregationType")),
        metric_name,
        expression: None,
        title: text_at(query, "/metricAliasData/title"),
    }
}

/// What a condition names, when the check has no query or formula of that name. It is judged by
/// the first one then.
pub(crate) fn unknown_query_of(
    check: &Value,
    condition: &Map<String, Value>,
) -> Option<UnknownQuery> {
    unknown_query(check.get("metricViewConfig")?, condition)
}

/// The place of the query an anomaly condition is about: the first one's when it names none of
/// the step's, and none when it is about a formula, which has no history of its own.
pub(crate) fn query_of_condition(check: &Value, condition: &Map<String, Value>) -> Option<usize> {
    let alias = option_text(condition.get("metricMonitorOptions"), "metricAlias");
    let meta = resolve_metric_alias_meta(check, alias);
    (!meta.is_formula).then(|| meta.index.unwrap_or(0))
}

/// The query or formula of a check that a criteria compares.
#[derive(Debug, Default)]
pub(crate) struct ComparedResult {
    /// Its place among the results of the check, and of each of its series.
    pub(crate) index: Option<usize>,
    pub(crate) unit: Option<String>,
    /// The metric of a query; a formula has none of its own.
    pub(crate) metric_name: Option<String>,
}

/// What a criteria compares: the query or formula that its first condition on a metric names, and
/// the first query when that is gone or none of them names one.
pub(crate) fn compared_result<'a>(
    check: &Value,
    criteria: &'a Map<String, Value>,
) -> Option<ComparedResult> {
    let conditions = criteria.get("filters").and_then(Value::as_array)?;
    let on_metrics = || {
        let conditions = conditions.iter().filter_map(Value::as_object);
        conditions.filter(|one| text_of(one, "checkOn") == extra_check_on::METRIC_VALUE)
    };
    let name_in = |condition: &'a Map<String, Value>| {
        option_text(condition.get("metricMonitorOptions"), "metricAlias")
    };
    let naming = on_metrics().find(|condition| name_in(condition).is_some());
    let condition = naming.or_else(|| on_metrics().next())?;
    let is_known = unknown_query_of(check, condition).is_none();
    let meta = resolve_metric_alias_meta(check, name_in(condition).filter(|_| is_known));
    let index = meta.index;
    Some(ComparedResult {
        index,
        unit: meta.legend_unit.filter(|_| index.is_some()),
        metric_name: meta.metric_name.filter(|_| index.is_some()),
    })
}

/// The value of a data point. JSON has no number for an infinite one, which is written as text.
fn value_of_point(point: &Value) -> Option<f64> {
    match point.get("value")? {
        Value::String(text) if text == "Infinity" => Some(f64::INFINITY),
        Value::String(text) if text == "-Infinity" => Some(f64::NEG_INFINITY),
        value => value.as_f64(),
    }
}

pub(super) fn extract_metric_timestamped_points(
    response: &Value,
    target_index: Option<usize>,
) -> Vec<(Option<i64>, f64)> {
    let mut out = Vec::new();
    let Some(results) = response.get("metricResult").and_then(Value::as_array) else {
        if let Some(v) = response
            .get("value")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        {
            out.push((None, v));
        }
        return out;
    };

    let result = target_index.and_then(|index| results.get(index));
    result
        .or(results.first())
        .map(points_of_result)
        .unwrap_or_default()
}

/// The data points a query or formula found, in their order.
fn points_of_result(result: &Value) -> Vec<(Option<i64>, f64)> {
    let mut out = Vec::new();
    if let Some(data) = result.get("data").and_then(Value::as_array) {
        for point in data {
            if let Some(value) = value_of_point(point) {
                out.push((data_point_ms(point), value));
            }
        }
    } else if let Some(values) = result.get("values").and_then(Value::as_array) {
        for value in values {
            if let Some(value) = value.as_f64().filter(|value| value.is_finite()) {
                out.push((None, value));
            }
        }
    } else if let Some(value) = result
        .get("value")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
    {
        out.push((None, value));
    }
    out
}

/// The time of a data point in milliseconds, or `None` when it cannot be read.
fn data_point_ms(point: &Value) -> Option<i64> {
    let timestamp = point.get("timestamp")?;
    timestamp
        .as_i64()
        .or_else(|| rfc3339_ms(timestamp.as_str()?))
}

fn rfc3339_ms(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp_millis())
}

fn array_at<'a>(of: &'a Value, key: &str) -> &'a [Value] {
    of.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// A named option, or `None` when it is missing, empty or not text.
fn option_text<'a>(options: Option<&'a Value>, key: &str) -> Option<&'a str> {
    options?
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// The field [`every_series_times`] is kept in, on the view of a response that one of its series
/// is judged by.
pub(crate) const EVERY_SERIES_TIMES: &str = "everySeriesTimes";

/// When the data points of every series of a metric response are, by query and formula: what a
/// series with too few of its own is judged by (`MetricMonitorCriteria.getSamplesOfEverySeries`).
pub(crate) fn every_series_times(response: &Value) -> Vec<EverySeriesTimes> {
    if let Some(known) = response.get(EVERY_SERIES_TIMES) {
        return serde_json::from_value(known.clone()).unwrap_or_default();
    }
    let mut times: Vec<EverySeriesTimes> = Vec::new();
    let mut add = |results: &[Value]| {
        let slots = times.len().max(results.len());
        times.resize_with(slots, EverySeriesTimes::default);
        for (slot, result) in times.iter_mut().zip(results) {
            let points = array_at(result, "data").iter();
            slot.add_series(&points.filter_map(data_point_ms).collect::<Vec<_>>());
        }
    };
    let series = array_at(response, "seriesBreakdown");
    if series.is_empty() {
        add(array_at(response, "metricResult"));
    }
    for one in series {
        let one = unpacked(one);
        match array_at(&one, "aggregatedResults") {
            [] => add(array_at(&one, "metricResult")),
            results => add(results),
        }
    }
    times
}

/// How a metric criteria reads its window (`EvaluateOverTimeType`): `evaluateOverTimeOptions` wins
/// over `metricMonitorOptions`, which reads any value unless it says otherwise. `None` for a
/// criteria with neither: every value has to meet it, however little of the window they cover.
fn metric_aggregation_type(filter: &Map<String, Value>) -> Option<&str> {
    let options = filter
        .get("metricMonitorOptions")
        .filter(|options| options.is_object());
    option_text(
        filter.get("evaluateOverTimeOptions"),
        "evaluateOverTimeType",
    )
    .or_else(|| option_text(options, "metricAggregationType"))
    .or(options.map(|_| "Any Value"))
}

/// How a metric criteria reads its window, for one that compares the values in it with a threshold
/// of its own.
pub(crate) fn compared_as(filter: &Map<String, Value>) -> Option<&str> {
    let filter_type = text_of(filter, "filterType");
    let reads_no_values = matches!(
        filter_type,
        extra_filter_type::IS_EMPTY | extra_filter_type::IS_NOT_EMPTY
    );
    let has_own_way = is_anomaly_filter_type(filter_type) || is_forecast_filter_type(filter_type);
    metric_aggregation_type(filter).filter(|_| !reads_no_values && !has_own_way)
}

/// Whether a metric criteria waits until its data covers the window: "All Values" for the whole
/// of it, "Average" for data that has not stopped.
pub(crate) fn waits_for_window(filter: &Map<String, Value>) -> bool {
    matches!(compared_as(filter), Some("All Values" | "Average"))
}

/// Whether a metric criteria asks if its data is fresh, and so when it arrived
/// (`MetricMonitorCriteria.judgesFreshness`).
pub(crate) fn judges_freshness(filter: &Map<String, Value>) -> bool {
    waits_for_window(filter) || is_forecast_filter_type(text_of(filter, "filterType"))
}

/// The window a metric response was read over, in milliseconds (`MetricWindowCoverage.getWindow`).
#[derive(Debug, Clone, Copy)]
pub(super) struct ReadWindow {
    pub(super) start_ms: i64,
    pub(super) end_ms: i64,
    /// Where its data is whole from: its start, or later when a read was cut at its row limit.
    complete_from_ms: i64,
    /// How long one data point stands for: the width of the time buckets.
    pub(super) data_point_ms: i64,
}

/// `None` when the response does not say what window it read: nothing can be judged against it.
pub(super) fn read_window(response: &Value) -> Option<ReadWindow> {
    let time = |pointer: &str| rfc3339_ms(response.pointer(pointer)?.as_str()?);
    let start_ms = time("/startAndEndDate/startValue")?;
    let end_ms = time("/startAndEndDate/endValue")?;
    if end_ms <= start_ms {
        return None;
    }
    let data_point_ms = response
        .get("dataPointIntervalMs")
        .and_then(Value::as_i64)
        .filter(|ms| *ms > 0)
        .unwrap_or_else(|| aggregation_bucket_seconds((end_ms - start_ms) / 1_000) * 1_000);
    Some(ReadWindow {
        start_ms,
        end_ms,
        complete_from_ms: time("/dataCompleteFrom")
            .map_or(start_ms, |from| from.clamp(start_ms, end_ms)),
        data_point_ms,
    })
}

/// What a monitor's series together say of how fresh one of them is.
#[derive(Debug, Clone, Copy, Default)]
struct MonitorFreshness {
    /// How often the series of the compared query report, and those of the query the criteria
    /// says reports as often (`cadenceMetricAlias`).
    interval_ms: Option<i64>,
    /// As far as the monitor's data reaches, for a Metrics monitor only. It reads any metric, and
    /// some sources deliver theirs minutes late by design (CloudWatch): measured against now,
    /// every series of it would look as if it had stopped. The infrastructure monitors read
    /// OneUptime's own collectors, which send what they read as they read it.
    newest_data_point_ms: Option<i64>,
    /// When the judged series' data arrived, when the worker read it.
    arrival: Option<MetricSeriesArrival>,
}

fn monitor_freshness(
    monitor_type: &str,
    response: &Value,
    every_series: &[EverySeriesTimes],
    filter: &Map<String, Value>,
    slot: usize,
) -> MonitorFreshness {
    let compared = every_series.get(slot).cloned().unwrap_or_default();
    let cadence_alias = option_text(filter.get("metricMonitorOptions"), "cadenceMetricAlias");
    let cadence = cadence_alias.and_then(|alias| {
        let slot = resolve_metric_alias_meta(response, Some(alias)).index;
        every_series.get(slot.unwrap_or(0))
    });
    MonitorFreshness {
        interval_ms: compared.interval_ms(cadence),
        newest_data_point_ms: compared
            .newest_ms()
            .filter(|_| monitor_type == monitor_type::METRICS),
        arrival: arrival_at(response, slot),
    }
}

/// When the data of a query or formula arrived, when the worker read it.
fn arrival_at(response: &Value, slot: usize) -> Option<MetricSeriesArrival> {
    let arrival = array_at(response, "metricResultArrivals").get(slot)?;
    serde_json::from_value(arrival.clone()).ok()
}

/// The given percentile of the values, between the two closest ranks. One that is not between 0
/// and 100 is read as the 95th (`CompareCriteria.getPercentileOf`).
pub(crate) fn percentile_of(values: &[f64], percentile: Option<f64>) -> Option<f64> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    sorted.sort_by(f64::total_cmp);
    let percentile = percentile
        .filter(|percentile| *percentile > 0.0 && *percentile < 100.0)
        .unwrap_or(DEFAULT_PERCENTILE);
    let rank = (percentile / 100.0) * sorted.len().checked_sub(1)? as f64;
    let lower = *sorted.get(rank.floor() as usize)?;
    let upper = *sorted.get(rank.ceil() as usize)?;
    Some(lower + (upper - lower) * rank.fract())
}

/// `Number(value)`: an option that may have been saved as text.
pub(crate) fn option_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => Some(ou_config::js::number(text)),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

/// How far ahead a forecast criteria looks: 7 days, unless it says so with a number of hours.
pub(crate) fn forecast_horizon_in_hours(filter: &Map<String, Value>) -> f64 {
    filter
        .get("metricMonitorOptions")
        .and_then(|options| options.pointer("/forecast/horizonInHours"))
        .and_then(Value::as_f64)
        .filter(|hours| hours.is_finite() && *hours > 0.0)
        .unwrap_or(DEFAULT_FORECAST_HORIZON_IN_HOURS)
}

/// What a forecast condition is judged by. A response that does not say what window it read is
/// forecast over what its data spans.
fn forecast_input<'a>(
    filter: &'a Map<String, Value>,
    threshold: f64,
    points: &'a [(i64, f64)],
    window: Option<ReadWindow>,
    freshness: MonitorFreshness,
) -> MetricForecastInput<'a> {
    let times = || points.iter().map(|(time, _)| *time);
    MetricForecastInput {
        points,
        window_start_ms: window
            .map_or_else(|| times().min().unwrap_or(0), |window| window.start_ms),
        window_end_ms: window.map_or_else(|| times().max().unwrap_or(0), |window| window.end_ms),
        horizon_hours: forecast_horizon_in_hours(filter),
        threshold,
        filter_type: text_of(filter, "filterType"),
        data_point_ms: window.map_or(0, |window| window.data_point_ms),
        monitor_newest_data_point_ms: freshness.newest_data_point_ms,
        arrival: freshness.arrival,
    }
}

/// What a filter on a metric reads in one series, as the evaluation log tells it.
#[derive(Debug)]
pub(crate) struct MetricReadings {
    /// The variable of its query or formula: "a".
    pub(crate) variable: Option<String>,
    /// In the unit they are shown in, the newest last.
    pub(crate) values: Vec<f64>,
    meta: MetricAliasMeta,
    unit: Option<String>,
}

impl MetricReadings {
    pub(crate) fn of(response: &Value, filter: &Map<String, Value>) -> Self {
        let options = filter.get("metricMonitorOptions");
        let alias = option_text(options, "metricAlias");
        let meta = resolve_metric_alias_meta(response, alias);
        let unit = option_text(options, "thresholdUnit").or(meta.unit());
        let points = extract_metric_timestamped_points(response, meta.index);
        let first = response.pointer("/metricViewConfig/queryConfigs/0/metricAliasData");
        let judged_by = unknown_query_of(response, filter).map(|query| query.judged_by);
        let named = || alias.or_else(|| option_text(first, "metricVariable"));
        Self {
            variable: judged_by.or_else(|| named().map(str::to_string)),
            values: points
                .into_iter()
                .map(|(_, value)| convert_metric_unit(value, meta.unit(), unit))
                .collect(),
            unit: unit.map(str::to_string),
            meta,
        }
    }

    pub(crate) fn style(&self) -> NumberStyle<'_> {
        self.meta.number_style(self.unit.as_deref())
    }
}

/// What a filter on a metric made of one series.
#[derive(Debug)]
pub(crate) enum MetricOutcome {
    /// It is met, and why.
    Met(EvaluationText),
    NotMet,
    /// It is not met, and `why` says more than the values.
    NotYet {
        nearness: Nearness,
        why: String,
    },
}

impl<T: Into<EvaluationText>> From<Option<T>> for MetricOutcome {
    fn from(reason: Option<T>) -> Self {
        reason.map_or(Self::NotMet, |reason| Self::Met(reason.into()))
    }
}

/// Data that arrives this late, or a data point late if that is more, is said to be late
/// (`NOTABLE_DATA_LAG_MS`).
const NOTABLE_LAG_MS: f64 = 120_000.0;

/// How late the data of a series arrives, when it is said to be late
/// (`MetricWindowCoverage.isNotableLag`).
fn notable_lag(window: ReadWindow, arrival: MetricSeriesArrival) -> Option<f64> {
    let notable = NOTABLE_LAG_MS.max(window.data_point_ms as f64);
    (arrival.lag_ms >= notable).then_some(arrival.lag_ms)
}

/// How late the data arrives that `filter` is judged on in one series, when the filter asks how
/// fresh it is and it is late.
pub(crate) fn lag_of_series(response: &Value, filter: &Map<String, Value>) -> Option<f64> {
    let window = read_window(response).filter(|_| judges_freshness(filter))?;
    let alias = option_text(filter.get("metricMonitorOptions"), "metricAlias");
    let slot = resolve_metric_alias_meta(response, alias)
        .index
        .unwrap_or(0);
    notable_lag(window, arrival_at(response, slot)?)
}

pub(super) fn judge_metric_filter(
    monitor_type: &str,
    response: &Value,
    filter: &Map<String, Value>,
    criteria_already_in_effect: bool,
) -> CheckJudgement {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::METRIC_VALUE {
        tracing::warn!(
            monitor_type = monitor_type::METRICS,
            check_on,
            "unrecognized metric monitor criteria filter; skipping"
        );
        return None.into();
    }
    judge_metric_value(monitor_type, response, filter, criteria_already_in_effect)
}

/// One series of a metric response, or the whole of one that has none, judged by one filter
/// (`MetricMonitorCriteria.evaluateOneSeries`).
pub(crate) fn judge_metric_value(
    monitor_type: &str,
    response: &Value,
    filter: &Map<String, Value>,
    criteria_already_in_effect: bool,
) -> CheckJudgement {
    let alias = option_text(filter.get("metricMonitorOptions"), "metricAlias");
    let meta = resolve_metric_alias_meta(response, alias);
    let points = extract_metric_timestamped_points(response, meta.index);
    if is_anomaly_filter_type(text_of(filter, "filterType")) && !points.is_empty() {
        return judge_metric_anomaly(response, filter, &meta, &points);
    }
    // One that was left out at some time does not meet "every value", also while the criteria is
    // in effect for it: an alert of Prometheus ends at that time too. Whether its data covers the
    // window is no question then.
    let asks_for_every_value =
        waits_for_window(filter) && metric_aggregation_type(filter) == Some("All Values");
    let why_not = asks_for_every_value
        .then(|| why_not_returned(response, meta.index.unwrap_or(0)))
        .flatten()
        .filter(|_| !points.is_empty());
    let in_effect = criteria_already_in_effect || why_not.is_some();
    let found = judge_metric_points(monitor_type, response, filter, &meta, points, in_effect);
    match why_not.filter(|_| matches!(found, MetricOutcome::Met(_))) {
        Some(why) => CheckJudgement::not_met(why),
        None => found.into(),
    }
}

/// The data points of one series, judged by anything but what is normal for them.
fn judge_metric_points(
    monitor_type: &str,
    response: &Value,
    filter: &Map<String, Value>,
    meta: &MetricAliasMeta,
    points: Vec<(Option<i64>, f64)>,
    criteria_already_in_effect: bool,
) -> MetricOutcome {
    let ft = text_of(filter, "filterType");
    let options = filter.get("metricMonitorOptions");

    // Whether there is data at all: before the threshold and the no-data policy, which these two
    // do not ask for.
    let name = meta.name();
    let no_data = format!("No data received for {name} in the evaluation window.");
    if ft == extra_filter_type::IS_EMPTY {
        return points.is_empty().then_some(no_data).into();
    }
    if ft == extra_filter_type::IS_NOT_EMPTY {
        return MetricOutcome::from(match points.len() {
            0 => None,
            1 => Some(format!("{name} sent 1 value in the evaluation window.")),
            count => Some(format!(
                "{name} sent {count} values in the evaluation window."
            )),
        });
    }
    let no_data_policy = option_text(options, "onNoDataPolicy").unwrap_or("Ignore");
    let no_data = || {
        Some(format!(
            "{no_data} The criteria is set to match without data."
        ))
    };
    if is_anomaly_filter_type(ft) {
        let is_told = no_data_policy == "Trigger" && !meta.is_formula;
        return is_told.then(no_data).flatten().into();
    }

    // A criteria without a threshold never matches, whatever its no-data policy.
    let Some(threshold) = parse_float(filter.get("value")) else {
        return MetricOutcome::NotMet;
    };
    // The worker converted the values from the metric's own unit to the query's, when it has one;
    // the threshold is in the unit chosen for it.
    let sample_unit = meta.unit();
    let display_unit = option_text(options, "thresholdUnit").or(sample_unit);
    let style = meta.number_style(display_unit);
    let condition = Condition {
        filter_type: ft,
        threshold,
    };
    let label = SentenceValue::from(meta.display_name());
    let window_type = metric_aggregation_type(filter).and_then(OverTimeType::named);
    let percentile = percentile_of_filter(filter);
    if points.is_empty() {
        return match no_data_policy {
            "Trigger" => no_data().into(),
            "Treat As Zero" if condition.is_met_by(0.0) => {
                let subject = reduced(label, window_type, percentile);
                number_found(subject, style, 0.0, condition).into()
            }
            _ => MetricOutcome::NotMet,
        };
    }

    let points: Vec<(Option<i64>, f64)> = points
        .into_iter()
        .map(|(time, value)| (time, convert_metric_unit(value, sample_unit, display_unit)))
        .collect();
    let window = read_window(response);
    let freshness = match window {
        Some(_) if judges_freshness(filter) => {
            let every_series = every_series_times(response);
            let slot = meta.index.unwrap_or(0);
            monitor_freshness(monitor_type, response, &every_series, filter, slot)
        }
        _ => MonitorFreshness::default(),
    };

    if is_forecast_filter_type(ft) {
        let timed: Vec<(i64, f64)> = points
            .iter()
            .filter_map(|(time, value)| Some(((*time)?, *value)))
            .collect();
        let input = forecast_input(filter, threshold, &timed, window, freshness);
        let outcome = evaluate_metric_forecast(&input);
        let told = forecast_told(meta.display_name(), style, &input, outcome);
        let nearness = match outcome {
            ForecastOutcome::Met(_) => return MetricOutcome::Met(told.into()),
            ForecastOutcome::NotMet(forecast) => Nearness::Forecast {
                projected: forecast.projected,
                is_above: forecast.is_above,
            },
            ForecastOutcome::Learning { .. } | ForecastOutcome::Stale { .. } => Nearness::Unknown,
        };
        return MetricOutcome::NotYet {
            nearness,
            why: told,
        };
    }

    let values: Vec<f64> = points.iter().map(|(_, value)| *value).collect();
    let found = window_found(label, style, &values, (window_type, percentile), condition);
    let Some(reason) = found.map(EvaluationText::from) else {
        return MetricOutcome::NotMet;
    };

    // Every value of the window meets the condition, and its data has to cover the window too:
    // `every` is true of a single reading. Only the first match waits. A series the criteria is
    // in effect for already is judged on its values, so a short gap in a firing series' data
    // neither resolves its incident nor opens it again a window later.
    if let Some(window) = window.filter(|_| waits_for_window(filter) && !criteria_already_in_effect)
    {
        let times_ms: Vec<i64> = points.iter().filter_map(|(time, _)| *time).collect();
        let wait = metric_window_wait(&MetricWindowCoverageInput {
            times_ms: &times_ms,
            window_start_ms: window.complete_from_ms,
            window_end_ms: window.end_ms,
            data_point_ms: window.data_point_ms,
            monitor_interval_ms: freshness.interval_ms,
            monitor_newest_data_point_ms: freshness.newest_data_point_ms,
            arrival: freshness.arrival,
        });
        // An average is of what arrived, holes and all, but not of a series that stopped: its
        // healthy values leave the window first.
        let is_waited_for = |wait: &WindowWait| {
            wait.shortfall == WindowShortfall::Stale || window_type == Some(OverTimeType::AllValues)
        };
        if let Some(wait) = wait.filter(is_waited_for) {
            let range = window.end_ms - window.start_ms;
            let length = window.end_ms - window.complete_from_ms;
            let awaited = AwaitedWindow {
                length,
                cut_from: (length < range).then_some(range),
                lag: freshness
                    .arrival
                    .and_then(|arrival| notable_lag(window, arrival)),
            };
            let covered_ms = wait.covered_ms;
            return MetricOutcome::NotYet {
                nearness: Nearness::Waits { covered_ms },
                why: format!("{reason} {}", waiting(awaited, wait)),
            };
        }
    }
    MetricOutcome::Met(reason)
}

#[cfg(test)]
#[path = "metric_reasons_tests.rs"]
mod reasons_tests;
