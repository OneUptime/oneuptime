use super::*;

// ============================================================================
// 11. Telemetry & Infrastructure Monitors
// ============================================================================

/// Default forecast look-ahead horizon (`CriteriaFilter.DEFAULT_FORECAST_HORIZON_IN_HOURS`, 7 days).
pub(crate) const DEFAULT_FORECAST_HORIZON_IN_HOURS: f64 = 168.0;
/// Default percentile for `EvaluateOverTimeType.Percentile` (`CompareCriteria.ts`).
const DEFAULT_METRIC_PERCENTILE: f64 = 95.0;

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

fn extract_timestamps_from_result_entry(item: &Value) -> Vec<i64> {
    item.get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|pt| {
            pt.get("timestamp").and_then(|t| {
                t.as_i64().or_else(|| {
                    t.as_str()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|dt| dt.timestamp_millis())
                })
            })
        })
        .collect()
}

/// Extracts per-series timestamp arrays for `target_index` across every series in
/// `seriesBreakdown` (for grouped monitors) or `metricResult` (for ungrouped monitors).
fn extract_all_series_timestamps(response: &Value, target_index: Option<usize>) -> Vec<Vec<i64>> {
    let pick_index = target_index.unwrap_or(0);
    if let Some(series_arr) = response
        .get("seriesBreakdown")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        let mut out = Vec::new();
        for item in series_arr {
            let results = item
                .get("aggregatedResults")
                .or_else(|| item.get("metricResult"))
                .and_then(Value::as_array);
            if let Some(entry) = results.and_then(|r| r.get(pick_index)) {
                let ts = extract_timestamps_from_result_entry(entry);
                if !ts.is_empty() {
                    out.push(ts);
                }
            }
        }
        return out;
    }
    let Some(results) = response.get("metricResult").and_then(Value::as_array) else {
        return Vec::new();
    };
    match results.get(pick_index) {
        Some(entry) => {
            let ts = extract_timestamps_from_result_entry(entry);
            if ts.is_empty() {
                Vec::new()
            } else {
                vec![ts]
            }
        }
        None => Vec::new(),
    }
}

/// Linear-interpolated percentile matching `CompareCriteria.getPercentileOf`.
fn compute_percentile(values: &[f64], raw_percentile: Option<f64>) -> Option<f64> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p = raw_percentile
        .filter(|p| p.is_finite() && *p > 0.0 && *p < 100.0)
        .unwrap_or(DEFAULT_METRIC_PERCENTILE);
    let rank = (p / 100.0) * ((sorted.len() - 1) as f64);
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    Some(sorted[lower] + (sorted[upper] - sorted[lower]) * (rank - lower as f64))
}

fn resolve_metric_cadence_and_freshness(
    monitor_type: &str,
    response: &Value,
    opts: Option<&Map<String, Value>>,
    alias_index: Option<usize>,
) -> (MonitorCadence, Option<i64>) {
    let compared_series_times = extract_all_series_timestamps(response, alias_index);
    let cadence_alias = opts
        .and_then(|o| o.get("cadenceMetricAlias"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut pooled_cadence_series = compared_series_times.clone();
    if let Some(ca) = cadence_alias {
        let cadence_meta = resolve_metric_alias_meta(response, Some(ca));
        if cadence_meta.index.is_some() {
            pooled_cadence_series
                .extend(extract_all_series_timestamps(response, cadence_meta.index));
        }
    }
    let pooled_interval = monitor_interval_ms_from_series(&pooled_cadence_series);
    let has_breakdown = response
        .get("seriesBreakdown")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let monitor_cadence = if cadence_alias.is_some() || has_breakdown {
        pooled_interval
            .map(MonitorCadence::Known)
            .unwrap_or(MonitorCadence::NoSeriesHasTwoPoints)
    } else if let Some(raw_iv) = response.get("monitorIntervalMs") {
        match raw_iv {
            Value::Number(n) => n
                .as_i64()
                .filter(|&ms| ms > 0)
                .map(MonitorCadence::Known)
                .unwrap_or(MonitorCadence::NoSeriesHasTwoPoints),
            Value::Null => MonitorCadence::NoSeriesHasTwoPoints,
            _ => pooled_interval
                .map(MonitorCadence::Known)
                .unwrap_or(MonitorCadence::NoSeriesHasTwoPoints),
        }
    } else {
        pooled_interval
            .map(MonitorCadence::Known)
            .unwrap_or(MonitorCadence::NoSeriesHasTwoPoints)
    };

    let judges_by_newest = response
        .get("judgesFreshnessByNewestData")
        .and_then(Value::as_bool)
        .unwrap_or(monitor_type == monitor_type::METRICS);
    let monitor_newest_data_point_ms = if judges_by_newest {
        newest_data_point_ms_from_series(&compared_series_times).or_else(|| {
            response
                .get("monitorNewestDataPointMs")
                .and_then(Value::as_i64)
        })
    } else {
        response
            .get("monitorNewestDataPointMs")
            .and_then(Value::as_i64)
    };
    (monitor_cadence, monitor_newest_data_point_ms)
}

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
    let threshold = parse_float(filter.get("value"));
    let opts = filter
        .get("metricMonitorOptions")
        .and_then(Value::as_object);
    let alias = opts
        .and_then(|o| o.get("metricAlias"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Precedence (`MetricMonitorCriteria.ts:313-319`): evaluateOverTimeOptions overrides
    // metricMonitorOptions; default when unset is `"Any Value"` (NOT `"Average"`!).
    let agg_type = filter
        .get("evaluateOverTimeOptions")
        .and_then(|v| v.get("evaluateOverTimeType"))
        .and_then(Value::as_str)
        .or_else(|| {
            opts.and_then(|o| o.get("metricAggregationType"))
                .and_then(Value::as_str)
        })
        .unwrap_or("Any Value");
    let no_data_policy = opts
        .and_then(|o| o.get("onNoDataPolicy"))
        .and_then(Value::as_str)
        .unwrap_or("Ignore");

    let meta = resolve_metric_alias_meta(response, alias);
    let raw_points = extract_metric_timestamped_points(response, meta.index);

    // Data presence (`Is Empty` / `Is Not Empty`) MUST run BEFORE threshold parsing and
    // BEFORE `onNoDataPolicy` (`MonitorCriteriaInstance.ts:537, 2402`).
    if ft == extra_filter_type::IS_EMPTY {
        return raw_points.is_empty().then(|| {
            format!(
                "No data received for {} in the evaluation window.",
                alias.unwrap_or("metric")
            )
        });
    }
    if ft == extra_filter_type::IS_NOT_EMPTY {
        return (!raw_points.is_empty()).then(|| {
            format!(
                "{} sent {} value(s) in the evaluation window.",
                alias.unwrap_or("Metric"),
                raw_points.len()
            )
        });
    }

    // Unit conversion (`MetricMonitorCriteria.ts` + `MetricUnitUtil.ts`):
    // Fetch stage already converts native -> legendUnit when legendUnit is set (or raw if unset),
    // so sample_unit = legend_unit ?? native_unit; display_unit = thresholdUnit ?? sample_unit.
    let sample_unit = meta.legend_unit.as_deref().or(meta.native_unit.as_deref());
    let threshold_unit = opts
        .and_then(|o| o.get("thresholdUnit"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let display_unit = threshold_unit.or(sample_unit);

    let converted_points: Vec<(Option<i64>, f64)> = raw_points
        .into_iter()
        .map(|(ts, v)| (ts, convert_metric_unit(v, sample_unit, display_unit)))
        .collect();
    let values: Vec<f64> = converted_points.iter().map(|(_, v)| *v).collect();

    if values.is_empty() {
        return match no_data_policy {
            "Trigger" => Some("No metric data received in the evaluation window.".to_string()),
            "Treat As Zero" => cmp_num(check_on, Some(0.0), threshold, ft),
            _ => None,
        };
    }

    // Window bounds (if present on response) for Forecast, Anomaly partial-bucket guard, and Coverage.
    let window_start_ms = response
        .pointer("/startAndEndDate/startValue")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis());
    let window_end_ms = response
        .pointer("/startAndEndDate/endValue")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis());
    // How long one data point stands for: the width of the time buckets the response was read
    // in (`dataPointIntervalMs`, `MetricWindowCoverage.getDataPointMs`).
    let bucket_ms = response
        .get("dataPointIntervalMs")
        .or_else(|| response.get("bucketSizeInMs"))
        .and_then(Value::as_i64)
        .filter(|ms| *ms > 0)
        .unwrap_or(60_000);

    // Anomaly conditions (`Anomalously High`, `Anomalously Low`, `Anomalous`).
    if is_anomaly_filter_type(ft) {
        let baseline_val = alias
            .and_then(|a| {
                response
                    .get("metricBaselinesByAlias")
                    .and_then(|m| m.get(a.trim_start_matches('$')))
            })
            .or_else(|| response.get("metricBaseline"));
        let baseline = parse_learned_baseline(baseline_val)?;
        let anom = extract_anomaly_options(filter);
        let baseline_scale = unit_conversion_factor(meta.native_unit.as_deref(), display_unit);
        let is_additive = matches!(
            meta.query_aggregation_type.as_deref(),
            Some("Sum") | Some("Count")
        );
        for (ts_opt, val) in &converted_points {
            let allow_low = if is_additive {
                match (ts_opt, window_start_ms, window_end_ms) {
                    (Some(ts), Some(ws), Some(we)) => *ts >= ws && (*ts + 2 * bucket_ms) <= we,
                    _ => true,
                }
            } else {
                true
            };
            if let Some(msg) = evaluate_anomaly_value_with_options(
                alias.unwrap_or(check_on),
                *val,
                &baseline,
                ft,
                AnomalyEvalOptions {
                    sensitivity: anom.sensitivity,
                    method: anom.method,
                    sigma_count: anom.sigma_count,
                    min_samples: anom.min_samples,
                    minimum_count: anom.minimum_count,
                    allow_low,
                    unit_scale_factor: baseline_scale,
                },
            ) {
                return Some(msg);
            }
        }
        return None;
    }

    // Pooled cadence & freshness metadata across all series of the monitor (and optional
    // `cadenceMetricAlias`), matching `MetricMonitorCriteria.ts:360-407`.
    let (monitor_cadence, monitor_newest_data_point_ms) =
        resolve_metric_cadence_and_freshness(monitor_type, response, opts, meta.index);

    // Forecast conditions (`Forecast Above`, `Forecast Below`).
    if is_forecast_filter_type(ft) {
        let th = threshold?;
        let horizon_hours = opts
            .and_then(|o| o.get("forecast"))
            .and_then(|f| f.get("horizonInHours"))
            .or_else(|| {
                filter
                    .get("forecastOptions")
                    .and_then(|v| v.get("horizonInHours"))
            })
            .or_else(|| opts.and_then(|o| o.get("forecastHorizonInHours")))
            .and_then(|v| convert_to_number(Some(v)))
            .filter(|h| h.is_finite() && *h > 0.0)
            .unwrap_or(DEFAULT_FORECAST_HORIZON_IN_HOURS);
        let timed: Vec<(i64, f64)> = converted_points
            .iter()
            .filter_map(|(ts, v)| ts.map(|t| (t, *v)))
            .collect();
        if timed.len() < 3 {
            return None;
        }
        let ws =
            window_start_ms.unwrap_or_else(|| timed.iter().map(|(t, _)| *t).min().unwrap_or(0));
        let we =
            window_end_ms.unwrap_or_else(|| timed.iter().map(|(t, _)| *t).max().unwrap_or(ws + 1));
        let freshness_ref = monitor_newest_data_point_ms.unwrap_or(we);
        return evaluate_metric_forecast(
            alias.unwrap_or(check_on),
            &timed,
            ws,
            we,
            horizon_hours,
            th,
            ft,
            bucket_ms,
            freshness_ref,
        );
    }

    // MetricWindowCoverage check for `All Values` and `Average` when window bounds are known.
    if let (Some(ws), Some(we)) = (window_start_ms, window_end_ms) {
        let mut sorted_ts: Vec<i64> = converted_points.iter().filter_map(|(ts, _)| *ts).collect();
        if !sorted_ts.is_empty() {
            sorted_ts.sort_unstable();
            let already_in_effect = criteria_already_in_effect
                || response.get("criteriaAlreadyInEffect") == Some(&Value::Bool(true));
            let freshness_ref = monitor_newest_data_point_ms
                .map(|n| (n + bucket_ms).min(we))
                .unwrap_or(we);
            if !check_metric_window_coverage_with_cadence(&MetricWindowCoverageInput {
                agg_type,
                sorted_times_ms: &sorted_ts,
                window_start_ms: ws,
                window_end_ms: we,
                data_point_ms: bucket_ms,
                monitor_cadence,
                freshness_ref_ms: freshness_ref,
                already_in_effect,
            }) {
                return None;
            }
        }
    }

    match agg_type {
        "All Values" => {
            let mut last_msg = None;
            for v in &values {
                let msg = cmp_num(check_on, Some(*v), threshold, ft)?;
                last_msg = Some(msg);
            }
            last_msg
        }
        "Any Value" => values
            .iter()
            .find_map(|v| cmp_num(check_on, Some(*v), threshold, ft)),
        "Sum" => {
            let sum: f64 = values.iter().sum();
            cmp_num(check_on, Some(sum), threshold, ft)
        }
        "Maximum Value" => {
            let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            cmp_num(check_on, Some(max), threshold, ft)
        }
        "Minimum Value" => {
            let min = values.iter().copied().fold(f64::INFINITY, f64::min);
            cmp_num(check_on, Some(min), threshold, ft)
        }
        "Average" => {
            let avg = values.iter().sum::<f64>() / (values.len() as f64);
            cmp_num(check_on, Some(avg), threshold, ft)
        }
        "Percentile" => {
            let raw_p = filter
                .get("evaluateOverTimeOptions")
                .and_then(|o| o.get("percentile"))
                .or_else(|| opts.and_then(|o| o.get("percentile")))
                .and_then(|v| convert_to_number(Some(v)));
            let pct = compute_percentile(&values, raw_p);
            cmp_num(check_on, pct, threshold, ft)
        }
        other => {
            tracing::warn!(
                monitor_type = monitor_type::METRICS,
                aggregation_type = other,
                filter_type = ft,
                "unrecognized metric aggregation type; falling back to Any Value"
            );
            values
                .iter()
                .find_map(|v| cmp_num(check_on, Some(*v), threshold, ft))
        }
    }
}
