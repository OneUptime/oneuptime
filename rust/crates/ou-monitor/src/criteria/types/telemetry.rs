use super::*;

// ============================================================================
// 11. Telemetry & Infrastructure Monitors
// ============================================================================

/// Default forecast look-ahead horizon (`CriteriaFilter.DEFAULT_FORECAST_HORIZON_IN_HOURS`, 7 days).
pub(crate) const DEFAULT_FORECAST_HORIZON_IN_HOURS: f64 = 168.0;
/// Default percentile for `EvaluateOverTimeType.Percentile` (`CompareCriteria.ts`).
pub(crate) const DEFAULT_PERCENTILE: f64 = 95.0;

/// Extracted anomaly configuration from `metricMonitorOptions.anomalyDetection`
/// (with fallback to legacy `anomalyOptions` / `anomalySensitivity` / `anomalyMethod`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ExtractedAnomalyOptions<'a> {
    pub(crate) sensitivity: Option<&'a str>,
    pub(crate) method: Option<&'a str>,
    pub(crate) window_days: Option<i64>,
    pub(crate) min_samples: Option<u64>,
    pub(crate) sigma_count: Option<f64>,
    pub(crate) minimum_count: Option<f64>,
}

/// Reads anomaly options from canonical `metricMonitorOptions.anomalyDetection`,
/// falling back to legacy keys only when absent.
pub(crate) fn extract_anomaly_options(filter: &Map<String, Value>) -> ExtractedAnomalyOptions<'_> {
    let mm_opts = filter
        .get("metricMonitorOptions")
        .and_then(Value::as_object);
    let anom_opts = mm_opts
        .and_then(|o| o.get("anomalyDetection"))
        .or_else(|| filter.get("anomalyOptions"))
        .or_else(|| mm_opts.and_then(|o| o.get("anomalyOptions")))
        .and_then(Value::as_object);
    let sensitivity = anom_opts
        .and_then(|o| o.get("sensitivity"))
        .or_else(|| mm_opts.and_then(|o| o.get("anomalySensitivity")))
        .and_then(Value::as_str);
    let method = anom_opts
        .and_then(|o| o.get("method"))
        .or_else(|| mm_opts.and_then(|o| o.get("anomalyMethod")))
        .and_then(Value::as_str);
    let window_days = anom_opts
        .and_then(|o| o.get("windowDays"))
        .and_then(|v| convert_to_number(Some(v)))
        .filter(|n| n.is_finite() && *n >= 1.0)
        .map(|n| n.round() as i64);
    let min_samples = anom_opts
        .and_then(|o| o.get("minSamples"))
        .and_then(|v| convert_to_number(Some(v)))
        .filter(|n| n.is_finite() && *n >= 1.0)
        .map(|n| n.round() as u64);
    let sigma_count = anom_opts
        .and_then(|o| o.get("sigmaCount"))
        .and_then(|v| convert_to_number(Some(v)))
        .filter(|n| n.is_finite() && *n > 0.0);
    let minimum_count = anom_opts
        .and_then(|o| o.get("minimumCount"))
        .and_then(|v| convert_to_number(Some(v)));
    ExtractedAnomalyOptions {
        sensitivity,
        method,
        window_days,
        min_samples,
        sigma_count,
        minimum_count,
    }
}

pub(crate) fn is_anomaly_filter_type(ft: &str) -> bool {
    matches!(
        ft,
        extra_filter_type::ANOMALOUSLY_HIGH
            | extra_filter_type::ANOMALOUSLY_LOW
            | extra_filter_type::ANOMALOUS
    )
}

pub(super) fn is_forecast_filter_type(ft: &str) -> bool {
    matches!(
        ft,
        extra_filter_type::FORECAST_ABOVE | extra_filter_type::FORECAST_BELOW
    )
}

pub(super) fn judge_count_with_anomaly(
    subject: &str,
    count: f64,
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
    let ft = text_of(filter, "filterType");
    if is_anomaly_filter_type(ft) {
        let baseline = parse_learned_baseline(response.get("countBaseline"))?;
        let anom = extract_anomaly_options(filter);
        return evaluate_count_anomaly_with_options(
            subject,
            count,
            &baseline,
            ft,
            AnomalyEvalOptions {
                sensitivity: anom.sensitivity,
                method: anom.method,
                sigma_count: anom.sigma_count,
                min_samples: anom.min_samples,
                minimum_count: anom.minimum_count,
                allow_low: true,
                unit_scale_factor: 1.0,
            },
        );
    }
    cmp_num(subject, Some(count), parse_float(filter.get("value")), ft)
}

pub(super) fn judge_log_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::LOG_COUNT {
        tracing::warn!(
            monitor_type = monitor_type::LOGS,
            check_on,
            "unrecognized log monitor filter"
        );
        return None;
    }
    let count = response
        .get("logCount")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    judge_count_with_anomaly(check_on, count, response, filter)
}

pub(super) fn judge_trace_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::SPAN_COUNT {
        tracing::warn!(
            monitor_type = monitor_type::TRACES,
            check_on,
            "unrecognized trace monitor filter"
        );
        return None;
    }
    let count = response
        .get("spanCount")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    judge_count_with_anomaly(check_on, count, response, filter)
}

pub(super) fn judge_exception_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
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
        return judge_count_with_anomaly(check_on, val.unwrap_or(0.0), response, filter);
    }
    cmp_num(check_on, val, parse_float(filter.get("value")), ft)
}

pub(super) fn judge_profile_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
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
            cmp_num(check_on, share, threshold, ft)
        }
        _ => None,
    }
}

pub(super) fn judge_security_events_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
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

pub(super) fn judge_llm_filter(response: &Value, filter: &Map<String, Value>) -> Option<String> {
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

pub(super) struct MetricAliasMeta {
    pub(super) index: Option<usize>,
    pub(super) is_formula: bool,
    pub(super) legend_unit: Option<String>,
    pub(super) native_unit: Option<String>,
    pub(super) query_aggregation_type: Option<String>,
}

pub(super) fn resolve_metric_alias_meta(response: &Value, alias: Option<&str>) -> MetricAliasMeta {
    let query_configs = response
        .pointer("/metricViewConfig/queryConfigs")
        .and_then(Value::as_array);
    let formula_configs = response
        .pointer("/metricViewConfig/formulaConfigs")
        .and_then(Value::as_array);
    let results = response.get("metricResult").and_then(Value::as_array);
    let native_units = response
        .get("nativeUnitsByMetricName")
        .and_then(Value::as_object);

    let wanted = alias.map(|a| a.trim().trim_start_matches('$'));
    let mut index: Option<usize> = None;
    let mut is_formula = false;
    let mut legend_unit: Option<String> = None;
    let mut native_unit: Option<String> = None;
    let mut query_agg: Option<String> = None;

    if let Some(qcs) = query_configs {
        let q_idx = match wanted {
            Some(w) => qcs.iter().position(|c| {
                c.pointer("/metricAliasData/metricVariable")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.trim_start_matches('$').eq_ignore_ascii_case(w))
            }),
            None => (!qcs.is_empty()).then_some(0),
        };
        if let Some(i) = q_idx {
            index = Some(i);
            let qc = &qcs[i];
            legend_unit = qc
                .pointer("/metricAliasData/legendUnit")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let metric_name = qc
                .pointer("/metricQueryData/filterData/metricName")
                .and_then(Value::as_str);
            native_unit = metric_name
                .and_then(|mn| native_units.and_then(|nu| nu.get(mn)))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            query_agg = qc
                .pointer("/metricQueryData/filterData/aggegationType")
                .or_else(|| qc.pointer("/metricQueryData/filterData/aggregationType"))
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }

    if index.is_none() {
        if let (Some(w), Some(fcs)) = (wanted, formula_configs) {
            let offset = query_configs.map_or(0, Vec::len);
            if let Some(fi) = fcs.iter().position(|f| {
                f.pointer("/metricAliasData/metricVariable")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.trim_start_matches('$').eq_ignore_ascii_case(w))
            }) {
                index = Some(offset + fi);
                is_formula = true;
                legend_unit = fcs[fi]
                    .pointer("/metricAliasData/legendUnit")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
            }
        }
    }

    if index.is_none() {
        if let (Some(w), Some(res)) = (wanted, results) {
            index = res.iter().position(|r| {
                r.get("alias")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.trim_start_matches('$').eq_ignore_ascii_case(w))
            });
        }
    }

    MetricAliasMeta {
        index,
        is_formula,
        legend_unit,
        native_unit,
        query_aggregation_type: query_agg,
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

    let slice: Vec<&Value> = match target_index.and_then(|i| results.get(i)) {
        Some(chosen) => vec![chosen],
        None => results.iter().take(1).collect(),
    };

    for item in slice {
        if let Some(data) = item.get("data").and_then(Value::as_array) {
            for pt in data {
                if let Some(v) = pt
                    .get("value")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                {
                    let ts_ms = pt.get("timestamp").and_then(|t| {
                        t.as_i64().or_else(|| {
                            t.as_str()
                                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                                .map(|dt| dt.timestamp_millis())
                        })
                    });
                    out.push((ts_ms, v));
                }
            }
        } else if let Some(vals) = item.get("values").and_then(Value::as_array) {
            for pt in vals {
                if let Some(v) = pt.as_f64().filter(|v| v.is_finite()) {
                    out.push((None, v));
                }
            }
        } else if let Some(v) = item
            .get("value")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        {
            out.push((None, v));
        }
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
    let series = array_at(response, "seriesBreakdown");
    let results_of_every_series: Vec<&[Value]> = if series.is_empty() {
        vec![array_at(response, "metricResult")]
    } else {
        series
            .iter()
            .map(|series| match array_at(series, "aggregatedResults") {
                [] => array_at(series, "metricResult"),
                results => results,
            })
            .collect()
    };
    let slots = results_of_every_series.iter().map(|results| results.len());
    let mut times = vec![EverySeriesTimes::default(); slots.max().unwrap_or(0)];
    for results in results_of_every_series {
        for (slot, result) in times.iter_mut().zip(results) {
            let points = array_at(result, "data").iter();
            slot.add_series(&points.filter_map(data_point_ms).collect::<Vec<_>>());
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

/// Whether a metric criteria waits until its data covers the window: "All Values" for the whole
/// of it, "Average" for data that has not stopped.
pub(crate) fn waits_for_window(filter: &Map<String, Value>) -> bool {
    let filter_type = text_of(filter, "filterType");
    !matches!(
        filter_type,
        extra_filter_type::IS_EMPTY | extra_filter_type::IS_NOT_EMPTY
    ) && !is_anomaly_filter_type(filter_type)
        && !is_forecast_filter_type(filter_type)
        && matches!(
            metric_aggregation_type(filter),
            Some("All Values" | "Average")
        )
}

/// Whether a metric criteria asks if its data is fresh, and so when it arrived
/// (`MetricMonitorCriteria.judgesFreshness`).
pub(crate) fn judges_freshness(filter: &Map<String, Value>) -> bool {
    waits_for_window(filter) || is_forecast_filter_type(text_of(filter, "filterType"))
}

/// The window a metric response was read over, in milliseconds (`MetricWindowCoverage.getWindow`).
#[derive(Debug, Clone, Copy)]
struct ReadWindow {
    start_ms: i64,
    end_ms: i64,
    /// Where its data is whole from: its start, or later when a read was cut at its row limit.
    complete_from_ms: i64,
    /// How long one data point stands for: the width of the time buckets.
    data_point_ms: i64,
}

/// `None` when the response does not say what window it read: nothing can be judged against it.
fn read_window(response: &Value) -> Option<ReadWindow> {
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
    filter: &Map<String, Value>,
    slot: usize,
) -> MonitorFreshness {
    let every_series = every_series_times(response);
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
        arrival: array_at(response, "metricResultArrivals")
            .get(slot)
            .and_then(|arrival| serde_json::from_value(arrival.clone()).ok()),
    }
}

/// The values of a window compared with the threshold (`CompareCriteria.compareCriteriaNumbers`).
fn compare_window(filter: &Map<String, Value>, values: &[f64], threshold: f64) -> Option<String> {
    let compare = |value: f64| {
        let filter_type = text_of(filter, "filterType");
        cmp_num(
            extra_check_on::METRIC_VALUE,
            Some(value),
            Some(threshold),
            filter_type,
        )
    };
    let sum: f64 = values.iter().sum();
    match metric_aggregation_type(filter) {
        Some("Any Value") => values.iter().find_map(|value| compare(*value)),
        Some("Sum") => compare(sum),
        Some("Average") => compare(sum / values.len() as f64),
        Some("Maximum Value") => compare(values.iter().copied().reduce(f64::max)?),
        Some("Minimum Value") => compare(values.iter().copied().reduce(f64::min)?),
        Some("Percentile") => {
            let options = filter.get("evaluateOverTimeOptions");
            let percentile = option_number(options.and_then(|options| options.get("percentile")));
            compare(percentile_of(values, percentile)?)
        }
        // "All Values", and a criteria that does not say how it reads its window.
        _ => {
            let mut finding = None;
            for value in values {
                finding = Some(compare(*value)?);
            }
            finding
        }
    }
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
fn forecast_horizon_in_hours(filter: &Map<String, Value>) -> f64 {
    filter
        .get("metricMonitorOptions")
        .and_then(|options| options.pointer("/forecast/horizonInHours"))
        .and_then(Value::as_f64)
        .filter(|hours| hours.is_finite() && *hours > 0.0)
        .unwrap_or(DEFAULT_FORECAST_HORIZON_IN_HOURS)
}

/// One series of a metric response, or the whole of one that has none, judged by one filter
/// (`MetricMonitorCriteria.evaluateOneSeries`).
pub(super) fn judge_metric_filter(
    monitor_type: &str,
    response: &Value,
    filter: &Map<String, Value>,
    criteria_already_in_effect: bool,
) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    if check_on != extra_check_on::METRIC_VALUE {
        tracing::warn!(
            monitor_type = monitor_type::METRICS,
            check_on,
            "unrecognized metric monitor criteria filter; skipping"
        );
        return None;
    }
    let ft = text_of(filter, "filterType");
    let options = filter.get("metricMonitorOptions");
    let alias = option_text(options, "metricAlias");
    let meta = resolve_metric_alias_meta(response, alias);
    let points = extract_metric_timestamped_points(response, meta.index);

    // Whether there is data at all: before the threshold and the no-data policy, which these two
    // do not ask for.
    if ft == extra_filter_type::IS_EMPTY {
        return points.is_empty().then(|| {
            format!(
                "No data received for {} in the evaluation window.",
                alias.unwrap_or("metric")
            )
        });
    }
    if ft == extra_filter_type::IS_NOT_EMPTY {
        return (!points.is_empty()).then(|| {
            format!(
                "{} sent {} value(s) in the evaluation window.",
                alias.unwrap_or("Metric"),
                points.len()
            )
        });
    }
    let no_data_policy = option_text(options, "onNoDataPolicy").unwrap_or("Ignore");
    let no_data = || Some("No metric data received in the evaluation window.".to_string());
    if is_anomaly_filter_type(ft) {
        return match (points.is_empty(), no_data_policy) {
            (false, _) => judge_metric_anomaly(response, filter, &meta, &points),
            (true, "Trigger") => no_data(),
            (true, _) => None,
        };
    }

    // A criteria without a threshold never matches, whatever its no-data policy.
    let threshold = parse_float(filter.get("value"))?;
    if points.is_empty() {
        return match no_data_policy {
            "Trigger" => no_data(),
            "Treat As Zero" => cmp_num(check_on, Some(0.0), Some(threshold), ft),
            _ => None,
        };
    }

    // The worker converted the values from the metric's own unit to the query's, when it has one;
    // the threshold is in the unit chosen for it.
    let sample_unit = meta.legend_unit.as_deref().or(meta.native_unit.as_deref());
    let display_unit = option_text(options, "thresholdUnit").or(sample_unit);
    let points: Vec<(Option<i64>, f64)> = points
        .into_iter()
        .map(|(time, value)| (time, convert_metric_unit(value, sample_unit, display_unit)))
        .collect();
    let window = read_window(response);
    let freshness = match window {
        Some(_) if judges_freshness(filter) => {
            monitor_freshness(monitor_type, response, filter, meta.index.unwrap_or(0))
        }
        _ => MonitorFreshness::default(),
    };

    if is_forecast_filter_type(ft) {
        let timed: Vec<(i64, f64)> = points
            .iter()
            .filter_map(|(time, value)| Some(((*time)?, *value)))
            .collect();
        // A response that does not say what window it read is forecast over what its data spans.
        let spanned = |ms: Option<i64>| ms.unwrap_or(0);
        let times = || timed.iter().map(|(time, _)| *time);
        return evaluate_metric_forecast(
            alias.unwrap_or(check_on),
            &MetricForecastInput {
                points: &timed,
                window_start_ms: window
                    .map_or_else(|| spanned(times().min()), |window| window.start_ms),
                window_end_ms: window
                    .map_or_else(|| spanned(times().max()), |window| window.end_ms),
                horizon_hours: forecast_horizon_in_hours(filter),
                threshold,
                filter_type: ft,
                data_point_ms: window.map_or(0, |window| window.data_point_ms),
                monitor_newest_data_point_ms: freshness.newest_data_point_ms,
                arrival: freshness.arrival,
            },
        );
    }

    let values: Vec<f64> = points.iter().map(|(_, value)| *value).collect();
    let finding = compare_window(filter, &values, threshold)?;

    // Every value of the window meets the condition, and its data has to cover the window too:
    // `every` is true of a single reading. Only the first match waits. A series the criteria is
    // in effect for already is judged on its values, so a short gap in a firing series' data
    // neither resolves its incident nor opens it again a window later.
    if let Some(window) = window.filter(|_| waits_for_window(filter) && !criteria_already_in_effect)
    {
        let times_ms: Vec<i64> = points.iter().filter_map(|(time, _)| *time).collect();
        let shortfall = metric_window_shortfall(&MetricWindowCoverageInput {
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
        let waits = match shortfall {
            Some(WindowShortfall::Stale) => true,
            Some(_) => metric_aggregation_type(filter) == Some("All Values"),
            None => false,
        };
        if waits {
            return None;
        }
    }
    Some(finding)
}

/// Whether any value is outside the band its history expects (`evaluateAnomaly`).
fn judge_metric_anomaly(
    response: &Value,
    filter: &Map<String, Value>,
    meta: &MetricAliasMeta,
    points: &[(Option<i64>, f64)],
) -> Option<String> {
    // A formula has no history of its own to compare with.
    if meta.is_formula {
        return None;
    }
    let alias = option_text(filter.get("metricMonitorOptions"), "metricAlias");
    let baseline = alias
        .and_then(|alias| {
            let baselines = response.get("metricBaselinesByAlias")?;
            baselines.get(alias.trim_start_matches('$'))
        })
        .or_else(|| response.get("metricBaseline"));
    let baseline = parse_learned_baseline(baseline)?;
    let anomaly = extract_anomaly_options(filter);
    let is_total = matches!(
        meta.query_aggregation_type.as_deref(),
        Some("Sum" | "Count")
    );
    let window = read_window(response);
    points.iter().find_map(|(time, value)| {
        // A sum or a count is what has arrived so far, so only a bucket inside the window with a
        // whole bucket after it can read low.
        let allow_low = match (time, window) {
            (Some(time), Some(window)) if is_total => {
                *time >= window.start_ms && *time + 2 * window.data_point_ms <= window.end_ms
            }
            _ => true,
        };
        evaluate_anomaly_value_with_options(
            alias.unwrap_or(extra_check_on::METRIC_VALUE),
            *value,
            &baseline,
            text_of(filter, "filterType"),
            AnomalyEvalOptions {
                sensitivity: anomaly.sensitivity,
                min_samples: anomaly.min_samples,
                allow_low,
                unit_scale_factor: 1.0,
                ..AnomalyEvalOptions::default()
            },
        )
    })
}
