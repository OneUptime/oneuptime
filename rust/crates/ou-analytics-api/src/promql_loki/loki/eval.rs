//! LogQL ClickHouse WHERE compiler and metric query evaluator (`LogQLEngine.ts`,
//! `LogQLClickhouseSource.ts`), bridging range aggregations into the shared PromQL
//! in-memory evaluator for full binary expressions, nested aggregations, and vector matching.

use super::super::*;
use super::labels::{
    append_logql_matcher_sql, label_value_sql, logql_labels_of, matches_all_labels,
    row_severity_number, DETECTED_LEVEL_SQL, LOGQL_DETECTED_LEVEL_LABEL,
};
use super::parser::{LogMetricFn, LogPipeline, LogQLMetricAst, LogQLRangeAgg, RichLogSelector};
use super::pipeline::{
    run_log_unwrap, run_rich_pipeline, LineFilterOp, RichLineFilter, RichLogStage,
    LOGQL_ERROR_LABEL,
};

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// Picks the sub-bucket interval (in seconds) for ClickHouse pre-aggregation so
/// sliding `[t - range_ms, t]` windows at `step_ms` remain exact without
/// exceeding 50,000 sub-buckets across `total_span_ms`.
pub(in crate::promql_loki) fn compute_loki_sub_bucket_secs(
    range_ms: i64,
    step_ms: i64,
    total_span_ms: i64,
) -> u64 {
    let range_s = u64::try_from((range_ms / 1_000).max(1)).unwrap_or(1);
    let step_s = u64::try_from((step_ms / 1_000).max(1)).unwrap_or(1);
    let ideal = gcd_u64(range_s, step_s).max(1);
    let span_s = u64::try_from((total_span_ms / 1_000).max(1)).unwrap_or(1);
    let min_for_cap = (span_s / 50_000).saturating_add(1);
    ideal.max(min_for_cap)
}

/// Evaluates sliding `[ts - range_ms, ts)` window sums (or per-second rates)
/// over sorted `(bucket_start_ms, count)` sub-buckets in `O(buckets + steps)`.
pub(in crate::promql_loki) fn evaluate_sliding_window_buckets(
    buckets: &[(i64, f64)],
    eval_timestamps: &[i64],
    range_ms: i64,
    sub_bucket_ms: i64,
    is_rate: bool,
) -> Vec<SamplePoint> {
    let range_secs = (range_ms as f64 / 1_000.0).max(1.0);
    let mut out = Vec::new();
    let mut left = 0usize;
    let mut right = 0usize;
    let mut running_sum = 0.0_f64;
    let mut active_count = 0usize;

    for &ts in eval_timestamps {
        let win_start = ts.saturating_sub(range_ms);
        let win_end = if range_ms < sub_bucket_ms {
            ts.saturating_add(1)
        } else {
            ts
        };
        while right < buckets.len() && buckets[right].0 < win_end {
            running_sum += buckets[right].1;
            active_count += 1;
            right += 1;
        }
        while left < right && buckets[left].0 < win_start {
            running_sum -= buckets[left].1;
            active_count -= 1;
            left += 1;
        }
        if active_count > 0 && running_sum > 0.0 {
            let value = if is_rate {
                running_sum / range_secs
            } else {
                running_sum
            };
            out.push(SamplePoint { ts_ms: ts, value });
        }
    }
    out
}

/// Appends source-evaluable line filters (including Loki 3 `or`-joined patterns) onto `stmt`.
pub(super) fn append_rich_line_filters_sql(stmt: &mut Statement, filters: &[&RichLineFilter]) {
    for lf in filters {
        if lf.values.is_empty() {
            continue;
        }
        let negated = matches!(lf.op, LineFilterOp::NotContains | LineFilterOp::NotRegex);
        let is_regex = matches!(lf.op, LineFilterOp::Regex | LineFilterOp::NotRegex);
        if lf.values.len() == 1 {
            let pat = &lf.values[0];
            match lf.op {
                LineFilterOp::Contains => {
                    stmt.push_sql(" AND position(coalesce(body, ''), ");
                    stmt.push_text_param(pat, ParamOptions::plain());
                    stmt.push_sql(") > 0");
                }
                LineFilterOp::NotContains => {
                    stmt.push_sql(" AND position(coalesce(body, ''), ");
                    stmt.push_text_param(pat, ParamOptions::plain());
                    stmt.push_sql(") = 0");
                }
                LineFilterOp::Regex => {
                    stmt.push_sql(" AND match(coalesce(body, ''), ");
                    stmt.push_text_param(pat, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                LineFilterOp::NotRegex => {
                    stmt.push_sql(" AND NOT match(coalesce(body, ''), ");
                    stmt.push_text_param(pat, ParamOptions::plain());
                    stmt.push_sql(")");
                }
            }
            continue;
        }
        stmt.push_sql(if negated { " AND NOT (" } else { " AND (" });
        for (idx, pat) in lf.values.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            if is_regex {
                stmt.push_sql("match(coalesce(body, ''), ");
                stmt.push_text_param(pat, ParamOptions::plain());
                stmt.push_sql(")");
            } else {
                stmt.push_sql("position(coalesce(body, ''), ");
                stmt.push_text_param(pat, ParamOptions::plain());
                stmt.push_sql(") > 0");
            }
        }
        stmt.push_sql(")");
    }
}

/// Builds a parameterized ClickHouse `WHERE` clause over `LogItemV3` for a `RichLogSelector`
/// with OTel label sanitization (`labelOfKeySql`), `DETECTED_LEVEL_SQL`, and `or`-joined line filters.
pub(super) fn build_rich_logql_where_sql(
    stmt: &mut Statement,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    selector: &RichLogSelector,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    stmt.push_sql(" AND retentionDate >= now()");
    service_filter.append_to_statement(stmt, "primaryEntityId");

    for matcher in &selector.matchers {
        append_logql_matcher_sql(stmt, matcher);
    }
    let source_lfs = selector.source_line_filters();
    append_rich_line_filters_sql(stmt, &source_lfs);
}

/// Builds a parameterized ClickHouse `WHERE` filter over `LogItemV3` for a public `LogPipeline`.
pub fn build_logql_where_sql(
    stmt: &mut Statement,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    pipeline: &LogPipeline,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    let rich = RichLogSelector {
        matchers: pipeline.matchers.clone(),
        stages: pipeline
            .line_filters
            .iter()
            .map(|lf| {
                RichLogStage::LineFilter(RichLineFilter {
                    op: lf.op,
                    values: vec![lf.pattern.clone()],
                })
            })
            .collect(),
    };
    build_rich_logql_where_sql(stmt, project_id, service_filter, &rich, start, end);
}

fn is_counted_at_source(range: &LogQLRangeAgg) -> bool {
    if range.unwrap.is_some() || !range.op.is_line_range_op() {
        return false;
    }
    range.selector.stages.iter().all(|s| {
        matches!(
            s,
            RichLogStage::LineFilter(_) | RichLogStage::Drop(_) | RichLogStage::Keep(_)
        )
    })
}

fn collect_needed_labels(expr: &RichPromExpr, out: &mut BTreeMap<String, Vec<String>>) {
    match expr {
        RichPromExpr::Aggregation {
            grouping: Some(Grouping::By(cols)),
            param: None,
            expr: inner,
            ..
        } => {
            if let RichPromExpr::VectorSelector(vs) = inner.as_ref() {
                if let Some(ref name) = vs.selector.metric_name {
                    out.insert(name.clone(), cols.clone());
                }
            }
            collect_needed_labels(inner, out);
        }
        RichPromExpr::Aggregation {
            grouping: None,
            param: None,
            expr: inner,
            ..
        } => {
            if let RichPromExpr::VectorSelector(vs) = inner.as_ref() {
                if let Some(ref name) = vs.selector.metric_name {
                    out.insert(name.clone(), Vec::new());
                }
            }
            collect_needed_labels(inner, out);
        }
        RichPromExpr::Aggregation { expr: inner, .. } | RichPromExpr::UnaryNeg(inner) => {
            collect_needed_labels(inner, out);
        }
        RichPromExpr::Binary { lhs, rhs, .. } => {
            collect_needed_labels(lhs, out);
            collect_needed_labels(rhs, out);
        }
        RichPromExpr::Call { args, .. } => {
            for a in args {
                collect_needed_labels(a, out);
            }
        }
        _ => {}
    }
}

fn equality_labels(matchers: &[LabelMatcher]) -> LabelMap {
    let mut out = LabelMap::new();
    for m in matchers {
        if m.op == MatchOp::Eq {
            out.entry(m.name.clone()).or_insert_with(|| m.value.clone());
        }
    }
    out
}

fn apply_drop_keep(stages: &[RichLogStage], labels: &mut LabelMap) {
    for st in stages {
        match st {
            RichLogStage::Drop(names) => {
                for n in names {
                    labels.remove(n);
                }
            }
            RichLogStage::Keep(names) => {
                labels.retain(|k, _| names.iter().any(|keep| keep == k));
            }
            _ => {}
        }
    }
}

fn aggregate_window_values(
    op: LogMetricFn,
    values: &[f64],
    bytes: f64,
    range_secs: f64,
    parameter: Option<f64>,
) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    match op {
        LogMetricFn::CountOverTime => Some(values.len() as f64),
        LogMetricFn::BytesOverTime => Some(bytes),
        LogMetricFn::BytesRate => Some(bytes / range_secs),
        LogMetricFn::AbsentOverTime => Some(1.0),
        LogMetricFn::Rate => Some(values.iter().sum::<f64>() / range_secs),
        LogMetricFn::SumOverTime => Some(values.iter().sum()),
        LogMetricFn::AvgOverTime => Some(values.iter().sum::<f64>() / values.len() as f64),
        LogMetricFn::MinOverTime => values.iter().copied().reduce(f64::min),
        LogMetricFn::MaxOverTime => values.iter().copied().reduce(f64::max),
        LogMetricFn::FirstOverTime => values.first().copied(),
        LogMetricFn::LastOverTime => values.last().copied(),
        LogMetricFn::StdvarOverTime | LogMetricFn::StddevOverTime => {
            let n = values.len() as f64;
            let mean = values.iter().sum::<f64>() / n;
            let var = values
                .iter()
                .map(|v| {
                    let d = v - mean;
                    d * d
                })
                .sum::<f64>()
                / n;
            Some(if op == LogMetricFn::StddevOverTime {
                var.sqrt()
            } else {
                var
            })
        }
        LogMetricFn::QuantileOverTime => {
            let mut copy = values.to_vec();
            sample_quantile(parameter.unwrap_or(0.5), &mut copy)
        }
    }
}

fn row_log_timestamp_ms(row: &Value, fallback_ms: i64) -> i64 {
    if let Some(ns) = row.get("timeUnixNano").and_then(|v| {
        v.as_u64()
            .map(i128::from)
            .or_else(|| v.as_i64().map(i128::from))
            .or_else(|| v.as_str().and_then(|s| s.parse::<i128>().ok()))
    }) {
        if ns > 0 {
            let ms = ns / 1_000_000;
            return if ns % 1_000_000 == 0 {
                ms as i64
            } else {
                (ms + 1) as i64
            };
        }
    }
    row.get("time")
        .and_then(Value::as_str)
        .and_then(|s| parse_datetime_str(s).ok())
        .map(|d| d.timestamp_millis())
        .unwrap_or(fallback_ms)
}

async fn eval_range_at_source(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    range: &LogQLRangeAgg,
    eval_timestamps_ms: &[i64],
    step_ms: Option<i64>,
    needed_labels: Option<&[String]>,
) -> Result<Vec<RawSeries>, PromEvalError> {
    let as_matrix = eval_timestamps_ms.len() > 1 || step_ms.is_some();
    let first_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
    let last_ts = eval_timestamps_ms.last().copied().unwrap_or(first_ts);
    let fetch_start_ms = first_ts
        .saturating_sub(range.range_ms)
        .saturating_sub(range.offset_ms);
    let fetch_end_ms = last_ts.saturating_sub(range.offset_ms);
    let fetch_start = Utc
        .timestamp_millis_opt(fetch_start_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let fetch_end = Utc
        .timestamp_millis_opt(fetch_end_ms)
        .single()
        .unwrap_or_else(Utc::now);

    let eff_step_ms = step_ms.unwrap_or(range.range_ms).max(1_000);
    let sub_bucket_secs = if as_matrix {
        compute_loki_sub_bucket_secs(
            range.range_ms,
            eff_step_ms,
            fetch_end_ms.saturating_sub(fetch_start_ms),
        )
    } else {
        (range.range_ms / 1_000).max(1) as u64
    };

    let agg_expr = match range.op {
        LogMetricFn::BytesRate | LogMetricFn::BytesOverTime => {
            "toFloat64(sum(length(coalesce(body, ''))))"
        }
        _ => "toFloat64(count())",
    };

    let extra_group_labels: Vec<String> = needed_labels
        .map(|cols| {
            cols.iter()
                .filter(|c| c.as_str() != LOGQL_DETECTED_LEVEL_LABEL)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let include_all_attrs = needed_labels.is_none();

    let mut stmt = if as_matrix {
        Statement::from_sql(format!(
            "SELECT toStartOfInterval(time, INTERVAL {sub_bucket_secs} SECOND) AS bucket, \
             {DETECTED_LEVEL_SQL} AS detected_level, {agg_expr} AS cnt"
        ))
    } else {
        Statement::from_sql(format!(
            "SELECT {DETECTED_LEVEL_SQL} AS detected_level, {agg_expr} AS cnt"
        ))
    };
    if include_all_attrs {
        stmt.push_sql(", attributes");
    } else {
        for (idx, lbl) in extra_group_labels.iter().enumerate() {
            let val_sql = label_value_sql(lbl);
            stmt.push_sql(&format!(", {val_sql} AS g{idx}"));
        }
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3");
    build_rich_logql_where_sql(
        &mut stmt,
        project_id,
        service_filter,
        &range.selector,
        fetch_start,
        fetch_end,
    );
    let mut grp = if as_matrix {
        String::from(" GROUP BY bucket, detected_level")
    } else {
        String::from(" GROUP BY detected_level")
    };
    if include_all_attrs {
        grp.push_str(", attributes");
    } else {
        for idx in 0..extra_group_labels.len() {
            grp.push_str(&format!(", g{idx}"));
        }
    }
    if as_matrix {
        stmt.push_sql(&format!("{grp} ORDER BY bucket ASC LIMIT 50000"));
    } else {
        stmt.push_sql(&format!("{grp} LIMIT 10000"));
    }

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .map_err(|e| {
            if e.is_timeout() {
                PromEvalError::Timeout(e.to_string())
            } else {
                PromEvalError::Internal(e)
            }
        })?;

    let range_secs = (range.range_ms as f64 / 1_000.0).max(1.0);
    let is_rate = matches!(range.op, LogMetricFn::Rate | LogMetricFn::BytesRate);
    let shifted_eval_ts: Vec<i64> = eval_timestamps_ms
        .iter()
        .map(|&ts| ts.saturating_sub(range.offset_ms))
        .collect();

    if range.op == LogMetricFn::AbsentOverTime {
        let mut all_buckets: BTreeMap<i64, f64> = BTreeMap::new();
        for row in &rows {
            let cnt = row
                .get("cnt")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0.0);
            if cnt <= 0.0 {
                continue;
            }
            let ts_ms = if as_matrix {
                row.get("bucket")
                    .and_then(Value::as_str)
                    .and_then(|s| parse_datetime_str(s).ok())
                    .map(|d| d.timestamp_millis())
                    .unwrap_or(fetch_end_ms)
            } else {
                fetch_end_ms
            };
            *all_buckets.entry(ts_ms).or_insert(0.0) += cnt;
        }
        let sorted_buckets: Vec<(i64, f64)> = all_buckets.into_iter().collect();
        let sub_bucket_ms = i64::try_from(sub_bucket_secs)
            .unwrap_or(1)
            .saturating_mul(1_000);
        let present = if as_matrix {
            evaluate_sliding_window_buckets(
                &sorted_buckets,
                &shifted_eval_ts,
                range.range_ms,
                sub_bucket_ms,
                false,
            )
            .into_iter()
            .map(|p| p.ts_ms)
            .collect::<BTreeSet<i64>>()
        } else if sorted_buckets.is_empty() {
            BTreeSet::new()
        } else {
            shifted_eval_ts.iter().copied().collect()
        };
        let pts: Vec<SamplePoint> = eval_timestamps_ms
            .iter()
            .zip(shifted_eval_ts.iter())
            .filter(|(_, shifted)| !present.contains(shifted))
            .map(|(&orig_ts, _)| SamplePoint {
                ts_ms: orig_ts,
                value: 1.0,
            })
            .collect();
        return Ok(if pts.is_empty() {
            Vec::new()
        } else {
            vec![RawSeries {
                labels: equality_labels(&range.selector.matchers),
                samples: pts,
                stale_timestamps_ms: Vec::new(),
                is_delta: false,
            }]
        });
    }

    let extract_row_labels = |row: &Value| -> LabelMap {
        let mut labels = if include_all_attrs {
            let sev = row.get("detected_level").and_then(Value::as_str);
            logql_labels_of(row.get("attributes").and_then(Value::as_object), None, sev)
        } else {
            let mut m = LabelMap::new();
            if let Some(lvl) = row
                .get("detected_level")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                m.insert(LOGQL_DETECTED_LEVEL_LABEL.to_string(), lvl.to_string());
            }
            for (idx, lbl) in extra_group_labels.iter().enumerate() {
                if let Some(gv) = row
                    .get(format!("g{idx}"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    m.insert(lbl.clone(), gv.to_string());
                }
            }
            m
        };
        apply_drop_keep(&range.selector.stages, &mut labels);
        labels
    };

    if !as_matrix {
        let orig_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
        let mut by_sig: BTreeMap<String, (LabelMap, f64)> = BTreeMap::new();
        for row in &rows {
            let labels = extract_row_labels(row);
            let cnt = row
                .get("cnt")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0.0);
            let sig = labels_signature(&labels);
            let entry = by_sig.entry(sig).or_insert_with(|| (labels, 0.0));
            entry.1 += cnt;
        }
        return Ok(by_sig
            .into_values()
            .filter(|(_, cnt)| *cnt > 0.0)
            .map(|(labels, cnt)| RawSeries {
                labels,
                samples: vec![SamplePoint {
                    ts_ms: orig_ts,
                    value: if is_rate { cnt / range_secs } else { cnt },
                }],
                stale_timestamps_ms: Vec::new(),
                is_delta: false,
            })
            .collect());
    }

    let sub_bucket_ms = i64::try_from(sub_bucket_secs)
        .unwrap_or(1)
        .saturating_mul(1_000);
    let mut buckets_by_series: BTreeMap<String, (LabelMap, BTreeMap<i64, f64>)> = BTreeMap::new();
    for row in &rows {
        let labels = extract_row_labels(row);
        let ts_ms = row
            .get("bucket")
            .and_then(Value::as_str)
            .and_then(|s| parse_datetime_str(s).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or(fetch_end_ms);
        let cnt = row
            .get("cnt")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0.0);
        let sig = labels_signature(&labels);
        let entry = buckets_by_series
            .entry(sig)
            .or_insert_with(|| (labels, BTreeMap::new()));
        *entry.1.entry(ts_ms).or_insert(0.0) += cnt;
    }

    let mut out = Vec::with_capacity(buckets_by_series.len());
    for (_, (labels, bucket_map)) in buckets_by_series {
        let buckets: Vec<(i64, f64)> = bucket_map.into_iter().collect();
        let shifted_samples = evaluate_sliding_window_buckets(
            &buckets,
            &shifted_eval_ts,
            range.range_ms,
            sub_bucket_ms,
            is_rate,
        );
        // Remap shifted evaluation timestamps back onto the original query step timestamps.
        let samples: Vec<SamplePoint> = shifted_samples
            .into_iter()
            .map(|p| SamplePoint {
                ts_ms: p.ts_ms.saturating_add(range.offset_ms),
                value: p.value,
            })
            .collect();
        if !samples.is_empty() {
            out.push(RawSeries {
                labels,
                samples,
                stale_timestamps_ms: Vec::new(),
                is_delta: false,
            });
        }
    }
    Ok(out)
}

async fn eval_range_with_pipeline(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    range: &LogQLRangeAgg,
    eval_timestamps_ms: &[i64],
) -> Result<Vec<RawSeries>, PromEvalError> {
    let first_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
    let last_ts = eval_timestamps_ms.last().copied().unwrap_or(first_ts);
    let fetch_start_ms = first_ts
        .saturating_sub(range.range_ms)
        .saturating_sub(range.offset_ms);
    let fetch_end_ms = last_ts.saturating_sub(range.offset_ms);
    let fetch_start = Utc
        .timestamp_millis_opt(fetch_start_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let fetch_end = Utc
        .timestamp_millis_opt(fetch_end_ms)
        .single()
        .unwrap_or_else(Utc::now);

    let mut stmt = Statement::from_sql(
        "SELECT time, timeUnixNano, severityText, severityNumber, body, attributes FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3");
    build_rich_logql_where_sql(
        &mut stmt,
        project_id,
        service_filter,
        &range.selector,
        fetch_start,
        fetch_end,
    );
    stmt.push_sql(" ORDER BY time ASC LIMIT 200000");

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .map_err(|e| {
            if e.is_timeout() {
                PromEvalError::Timeout(e.to_string())
            } else {
                PromEvalError::Internal(e)
            }
        })?;

    type StreamSamples = (LabelMap, Vec<(i64, f64, f64)>);
    let mut per_stream: BTreeMap<String, StreamSamples> = BTreeMap::new();
    let mut all_sample_times: Vec<i64> = Vec::new();

    for row in &rows {
        let base_labels = logql_labels_of(
            row.get("attributes").and_then(Value::as_object),
            row_severity_number(row),
            row.get("severityText").and_then(Value::as_str),
        );
        if !matches_all_labels(&base_labels, &range.selector.matchers) {
            continue;
        }
        let body = row
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let Some((final_body, after_stages)) =
            run_rich_pipeline(&range.selector.stages, body, base_labels)
        else {
            continue;
        };
        let (val, final_labels) = if let Some(ref unwrap) = range.unwrap {
            let Some((u_val, u_labels)) = run_log_unwrap(unwrap, after_stages) else {
                continue;
            };
            (u_val, u_labels)
        } else {
            (1.0, after_stages)
        };
        if let Some(err_code) = final_labels
            .get(LOGQL_ERROR_LABEL)
            .filter(|s| !s.is_empty())
        {
            return Err(PromEvalError::BadData(format!(
                "pipeline error {err_code}; filter error lines out with `| __error__=\"\"`"
            )));
        }
        let grouped_labels = match &range.grouping {
            Some(g) => project_group_labels(&final_labels, Some(g)),
            None => final_labels,
        };
        let ts_ms = row_log_timestamp_ms(row, fetch_end_ms);
        all_sample_times.push(ts_ms);
        let sig = labels_signature(&grouped_labels);
        per_stream
            .entry(sig)
            .or_insert_with(|| (grouped_labels, Vec::new()))
            .1
            .push((ts_ms, val, final_body.len() as f64));
    }

    if range.op == LogMetricFn::AbsentOverTime {
        let pts: Vec<SamplePoint> = eval_timestamps_ms
            .iter()
            .filter(|&&ts| {
                let to_ms = ts.saturating_sub(range.offset_ms);
                let from_ms = to_ms.saturating_sub(range.range_ms);
                !all_sample_times.iter().any(|&t| t > from_ms && t <= to_ms)
            })
            .map(|&ts| SamplePoint {
                ts_ms: ts,
                value: 1.0,
            })
            .collect();
        return Ok(if pts.is_empty() {
            Vec::new()
        } else {
            vec![RawSeries {
                labels: equality_labels(&range.selector.matchers),
                samples: pts,
                stale_timestamps_ms: Vec::new(),
                is_delta: false,
            }]
        });
    }

    let range_secs = (range.range_ms as f64 / 1_000.0).max(1.0);
    let mut out = Vec::with_capacity(per_stream.len());
    for (_, (labels, mut events)) in per_stream {
        events.sort_by_key(|(t, _, _)| *t);
        let mut samples = Vec::new();
        for &ts in eval_timestamps_ms {
            let to_ms = ts.saturating_sub(range.offset_ms);
            let from_ms = to_ms.saturating_sub(range.range_ms);
            let mut vals = Vec::new();
            let mut bytes = 0.0_f64;
            for &(t, v, b) in &events {
                if t > from_ms && t <= to_ms {
                    vals.push(v);
                    bytes += b;
                }
            }
            if let Some(agg) =
                aggregate_window_values(range.op, &vals, bytes, range_secs, range.parameter)
            {
                samples.push(SamplePoint {
                    ts_ms: ts,
                    value: agg,
                });
            }
        }
        if !samples.is_empty() {
            out.push(RawSeries {
                labels,
                samples,
                stale_timestamps_ms: Vec::new(),
                is_delta: false,
            });
        }
    }
    Ok(out)
}

/// Evaluates a full `LogQLMetricAst` (including binary expressions, nested aggregations,
/// `offset`, and all 14 range operations) by computing each range aggregation and running
/// the outer PromQL AST via `eval_rich_prom_expr`.
pub(super) async fn eval_logql_metric(
    state: &AnalyticsApiState,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    ast: &LogQLMetricAst,
    eval_timestamps_ms: &[i64],
    step_ms: Option<i64>,
) -> Result<EvalValue, PromEvalError> {
    let mut needed = BTreeMap::new();
    collect_needed_labels(&ast.expr, &mut needed);

    let mut series_by_name: BTreeMap<String, Vec<RawSeries>> = BTreeMap::new();
    for range in &ast.ranges {
        let raw = if is_counted_at_source(range) {
            eval_range_at_source(
                state,
                project_id,
                service_filter,
                range,
                eval_timestamps_ms,
                step_ms,
                needed.get(&range.series_name).map(Vec::as_slice),
            )
            .await?
        } else {
            eval_range_with_pipeline(state, project_id, service_filter, range, eval_timestamps_ms)
                .await?
        };
        series_by_name.insert(range.series_name.clone(), raw);
    }

    let first_ts = eval_timestamps_ms.first().copied().unwrap_or(0);
    let last_ts = eval_timestamps_ms.last().copied().unwrap_or(first_ts);
    // Exact-step lookback (`1ms`): each LogQL range aggregation produces samples at the
    // exact step timestamps so outer PromQL expressions read only the current step.
    let ctx = EvalContext::in_memory(&series_by_name, first_ts, last_ts, 1);
    eval_rich_prom_expr(&ctx, &ast.expr, eval_timestamps_ms).await
}
