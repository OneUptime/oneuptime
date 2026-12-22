//! Telemetry traces and LLM observability handlers (`traces_llm`).

mod llm_setup_check;
mod llm_usage;
mod trace_health;

pub(super) use super::*;
pub(super) use llm_setup_check::llm_setup_check;
pub(super) use llm_usage::{llm_metric_usage, llm_usage};
pub(super) use trace_health::traces_health;

// ============================================================================
// Traces Endpoints
// ============================================================================

/// Parses a trace span status code from either numeric (`0`, `1`, `2`) or string
/// (`"0"`, `"1"`, `"2"`, `"UNSET"`, `"OK"`, `"ERROR"`, `"STATUS_CODE_UNSET"`,
/// `"STATUS_CODE_OK"`, `"STATUS_CODE_ERROR"`, case-insensitive) into ClickHouse's
/// canonical `SpanItemV3.statusCode` integer (`0`, `1`, `2`), matching Node's
/// `TelemetryAPI` trace histogram (#14332).
pub fn parse_trace_status_code(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return matches!(n, 0..=2).then_some(n);
    }
    if let Some(n) = value.as_u64() {
        return (n <= 2).then_some(n as i64);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && (0.0..=2.0).contains(&f) {
            return Some(f as i64);
        }
        return None;
    }
    let s = value.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return matches!(n, 0..=2).then_some(n);
    }
    match s.to_ascii_uppercase().as_str() {
        "UNSET" | "STATUS_CODE_UNSET" => Some(0),
        "OK" | "STATUS_CODE_OK" => Some(1),
        "ERROR" | "STATUS_CODE_ERROR" => Some(2),
        _ => None,
    }
}

pub(in crate::telemetry_api) fn parse_trace_status_code_list(
    body: &Map<String, Value>,
    key: &str,
) -> Vec<i64> {
    let Some(arr) = body.get(key).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(code) = parse_trace_status_code(item) {
            if !out.contains(&code) {
                out.push(code);
            }
        }
    }
    out
}

pub(in crate::telemetry_api) fn append_trace_status_filters(
    stmt: &mut Statement,
    body: &Map<String, Value>,
) {
    let mut included = parse_trace_status_code_list(body, "statusCodes");
    if included.is_empty() {
        included = parse_trace_status_code_list(body, "spanStatuses");
    }
    if !included.is_empty() {
        stmt.push_sql(" AND statusCode IN (");
        for (idx, code) in included.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_param(ChParamType::Int64, code.to_string());
        }
        stmt.push_sql(")");
    }
    let excluded = parse_trace_status_code_list(body, "excludedStatusCodes");
    if !excluded.is_empty() {
        stmt.push_sql(" AND statusCode NOT IN (");
        for (idx, code) in excluded.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_param(ChParamType::Int64, code.to_string());
        }
        stmt.push_sql(")");
    }
}

pub(super) fn map_trace_status_series(value: &Value) -> &'static str {
    match parse_trace_status_code(value) {
        Some(1) => "ok",
        Some(2) => "error",
        _ => "unset",
    }
}

/// Authorizes an optional secondary telemetry signal (`LogItemV3` for trace
/// health/setup check, `MetricItemV3` for LLM usage & setup checks) under the
/// caller's own RBAC and `@OwnedThrough` scope. Returns `Ok(None)` when the
/// caller lacks read access to that signal or when all requested services are
/// outside scope, matching Node's `getTraceHealthLogFilter` (`TelemetryAPI.ts:1958-1979`).
async fn optional_secondary_signal_filter(
    headers: &RequestCaller,
    raw_body: &Value,
    sig: SignalSpec,
    requested: Option<&[String]>,
    excluded: Option<&[String]>,
) -> Result<Option<TelemetryServiceFilter>, AnalyticsApiError> {
    match authorize_guarded_read(headers, Some(raw_body), sig.table, "Invalid Project ID").await {
        Ok((_, scope)) => {
            let filter = scope.to_service_filter(requested, excluded);
            Ok((!filter.denies_all()).then_some(filter))
        }
        Err(AnalyticsApiError::NotAuthorized(_)) => Ok(None),
        Err(other) => Err(other),
    }
}

pub(in crate::telemetry_api) async fn traces_histogram(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_TRACE).await?;
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let tz = bucket_timezone_opt(&req.body, bucket_mins);
    let bucket_expr = bucket_sql_expr(SIG_TRACE.ts_col, bucket_mins, tz.as_deref());

    let mut stmt = Statement::from_sql(format!(
        "SELECT {bucket_expr} AS time, statusCode AS series, count() AS count FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    append_trace_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref())?;
    stmt.push_sql(" GROUP BY time, series ORDER BY time ASC LIMIT 10000");

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    let buckets: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let series = o
                .get("series")
                .map(map_trace_status_series)
                .unwrap_or("unset");
            json!({
                "time": format_bucket_iso(o.get("time")),
                "series": series,
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();

    let mut resp = Map::new();
    resp.insert("buckets".into(), Value::Array(buckets));
    if let Some(t) = tz {
        resp.insert("bucketTimezone".into(), json!(t));
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

pub(in crate::telemetry_api) async fn traces_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let defaults = build_default_facet_keys(&["primaryEntityId"], &["statusCode", "kind", "name"]);
    run_signal_facets(st, h, b, SIG_TRACE, &defaults, 1).await
}

pub(in crate::telemetry_api) async fn traces_analytics(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_TRACE).await?;
    let chart_type = req
        .body
        .get("chartType")
        .and_then(Value::as_str)
        .unwrap_or("timeseries");
    let metric = req
        .body
        .get("metric")
        .or_else(|| req.body.get("aggregationType"))
        .and_then(Value::as_str)
        .unwrap_or("count");
    let group_by = extract_group_by_vec(&req.body);
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .clamp(1, 1000);
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let tz = bucket_timezone_opt(&req.body, bucket_mins);

    let metric_expr = match metric {
        "errorCount" => "countIf(statusCode = 2)",
        "avgDuration" | "avg" => "avg(durationUnixNano) / 1e6",
        "minDuration" | "min" => "min(durationUnixNano) / 1e6",
        "maxDuration" | "max" => "max(durationUnixNano) / 1e6",
        "p50Duration" | "p50" => "quantile(0.50)(durationUnixNano) / 1e6",
        "p90Duration" | "p90" => "quantile(0.90)(durationUnixNano) / 1e6",
        "p95Duration" | "p95" => "quantile(0.95)(durationUnixNano) / 1e6",
        "p99Duration" | "p99" => "quantile(0.99)(durationUnixNano) / 1e6",
        _ => "count()",
    };

    match chart_type {
        "toplist" => {
            let field = group_by.first().map(String::as_str).unwrap_or("name");
            let mut stmt = Statement::from_sql("SELECT ");
            push_group_field_expr(&mut stmt, SIG_TRACE.table, field)?;
            stmt.push_sql(&format!(
                " AS value, {metric_expr} AS metricValue, count() AS count FROM "
            ));
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".SpanItemV3");
            append_common_where(&mut stmt, SIG_TRACE, &req)?;
            append_group_by_dimension_filters(&mut stmt, &[field.to_string()]);
            append_trace_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref())?;
            stmt.push_sql(&format!(
                " GROUP BY value ORDER BY metricValue DESC LIMIT {limit}"
            ));
            let rows = st
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await?;
            let data: Vec<Value> = rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    json!({
                        "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                        "metricValue": json_to_f64(o.get("metricValue")),
                        "count": json_to_u64(o.get("count")),
                    })
                })
                .collect();
            Ok((StatusCode::OK, Json(json!({ "data": data }))).into_response())
        }
        "table" => {
            let mut stmt = Statement::from_sql(
                "SELECT count() AS count, countIf(statusCode = 2) AS errorCount, \
                 avg(durationUnixNano) / 1e6 AS avgDurationMs, \
                 quantile(0.50)(durationUnixNano) / 1e6 AS p50DurationMs, \
                 quantile(0.90)(durationUnixNano) / 1e6 AS p90DurationMs, \
                 quantile(0.95)(durationUnixNano) / 1e6 AS p95DurationMs, \
                 quantile(0.99)(durationUnixNano) / 1e6 AS p99DurationMs, \
                 min(durationUnixNano) / 1e6 AS minDurationMs, \
                 max(durationUnixNano) / 1e6 AS maxDurationMs",
            );
            for (idx, g) in group_by.iter().enumerate() {
                stmt.push_sql(", ");
                push_group_field_expr(&mut stmt, SIG_TRACE.table, g)?;
                stmt.push_sql(&format!(" AS g_{idx}"));
            }
            stmt.push_sql(" FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".SpanItemV3");
            append_common_where(&mut stmt, SIG_TRACE, &req)?;
            append_group_by_dimension_filters(&mut stmt, &group_by);
            append_trace_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref())?;
            if !group_by.is_empty() {
                stmt.push_sql(" GROUP BY ");
                for idx in 0..group_by.len() {
                    if idx > 0 {
                        stmt.push_sql(", ");
                    }
                    stmt.push_sql(&format!("g_{idx}"));
                }
            }
            let sort_col = match req
                .body
                .get("tableSort")
                .and_then(|s| s.get("column"))
                .and_then(Value::as_str)
            {
                Some("errorCount") => "errorCount",
                Some("avg") => "avgDurationMs",
                Some("p50") => "p50DurationMs",
                Some("p90") => "p90DurationMs",
                Some("p95") => "p95DurationMs",
                Some("p99") => "p99DurationMs",
                Some("min") => "minDurationMs",
                Some("max") => "maxDurationMs",
                Some("group") if !group_by.is_empty() => "g_0",
                _ => "count",
            };
            let sort_dir = match req
                .body
                .get("tableSort")
                .and_then(|s| s.get("direction"))
                .and_then(Value::as_str)
            {
                Some("asc") => "ASC",
                _ => "DESC",
            };
            stmt.push_sql(&format!(" ORDER BY {sort_col} {sort_dir} LIMIT {limit}"));

            let rows = st
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await?;
            let data: Vec<Value> = rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    let mut gv = Map::new();
                    for (idx, g) in group_by.iter().enumerate() {
                        gv.insert(
                            g.clone(),
                            json!(o
                                .get(&format!("g_{idx}"))
                                .and_then(Value::as_str)
                                .unwrap_or("")),
                        );
                    }
                    json!({
                        "groupValues": gv,
                        "count": json_to_u64(o.get("count")),
                        "errorCount": json_to_u64(o.get("errorCount")),
                        "avgDurationMs": json_to_f64(o.get("avgDurationMs")),
                        "p50DurationMs": json_to_f64(o.get("p50DurationMs")),
                        "p90DurationMs": json_to_f64(o.get("p90DurationMs")),
                        "p95DurationMs": json_to_f64(o.get("p95DurationMs")),
                        "p99DurationMs": json_to_f64(o.get("p99DurationMs")),
                        "minDurationMs": json_to_f64(o.get("minDurationMs")),
                        "maxDurationMs": json_to_f64(o.get("maxDurationMs")),
                    })
                })
                .collect();
            Ok((StatusCode::OK, Json(json!({ "data": data }))).into_response())
        }
        _ => {
            let bucket_expr = bucket_sql_expr(SIG_TRACE.ts_col, bucket_mins, tz.as_deref());
            let mut stmt = Statement::from_sql(format!(
                "SELECT {bucket_expr} AS time, {metric_expr} AS value"
            ));
            for (idx, g) in group_by.iter().enumerate() {
                stmt.push_sql(", ");
                push_group_field_expr(&mut stmt, SIG_TRACE.table, g)?;
                stmt.push_sql(&format!(" AS g_{idx}"));
            }
            stmt.push_sql(" FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".SpanItemV3");
            append_common_where(&mut stmt, SIG_TRACE, &req)?;
            append_group_by_dimension_filters(&mut stmt, &group_by);
            append_trace_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref())?;
            stmt.push_sql(" GROUP BY time");
            for idx in 0..group_by.len() {
                stmt.push_sql(&format!(", g_{idx}"));
            }
            stmt.push_sql(" ORDER BY time ASC LIMIT 10000");

            let rows = st
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await?;
            let data: Vec<Value> = rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    let mut gv = Map::new();
                    for (idx, g) in group_by.iter().enumerate() {
                        gv.insert(
                            g.clone(),
                            json!(o
                                .get(&format!("g_{idx}"))
                                .and_then(Value::as_str)
                                .unwrap_or("")),
                        );
                    }
                    json!({
                        "time": format_bucket_iso(o.get("time")),
                        "value": json_to_f64(o.get("value")),
                        "groupValues": gv,
                    })
                })
                .collect();
            let mut resp = Map::new();
            resp.insert("data".into(), Value::Array(data));
            if let Some(t) = tz {
                resp.insert("bucketTimezone".into(), json!(t));
            }
            Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
        }
    }
}

pub(in crate::telemetry_api) async fn traces_session_count(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_TRACE).await?;
    let count_installs = req.body.get("countInstalls").and_then(Value::as_bool) == Some(true);

    let mut stmt = Statement::from_sql(
        "SELECT uniqIf(sessionId, sessionId != '') AS sessions, count() AS spans",
    );
    if count_installs {
        stmt.push_sql(&format!(
            ", uniqIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS installs"
        ));
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    append_trace_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref())?;

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    let mut resp = Map::new();
    resp.insert(
        "sessions".into(),
        json!(rows
            .first()
            .map(|r| json_to_u64(r.get("sessions")))
            .unwrap_or(0)),
    );
    resp.insert(
        "spans".into(),
        json!(rows
            .first()
            .map(|r| json_to_u64(r.get("spans")))
            .unwrap_or(0)),
    );
    if count_installs {
        resp.insert(
            "installs".into(),
            json!(rows
                .first()
                .map(|r| json_to_u64(r.get("installs")))
                .unwrap_or(0)),
        );
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

pub(in crate::telemetry_api) async fn traces_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_TRACE).await?;
    let monitor_obj = req
        .body
        .get("traceMonitor")
        .and_then(Value::as_object)
        .unwrap_or(&req.body);
    let window_secs = monitor_obj
        .get("lastXSecondsOfSpans")
        .and_then(Value::as_i64)
        .unwrap_or(60);
    let empty_fps = HashSet::new();
    run_bucketed_monitor_preview(&st, SIG_TRACE, &req, monitor_obj, window_secs, &empty_fps).await
}
