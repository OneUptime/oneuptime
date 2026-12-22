//! Telemetry traces and LLM observability handlers.

use super::*;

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

pub(super) fn parse_trace_status_code_list(body: &Map<String, Value>, key: &str) -> Vec<i64> {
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

pub(super) fn append_trace_status_filters(stmt: &mut Statement, body: &Map<String, Value>) {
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

pub(super) async fn traces_histogram(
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

/// Authorizes an optional secondary telemetry signal (`LogItemV3` for trace
/// health, `MetricItemV3` for LLM setup checks) under the caller's own RBAC and
/// `@OwnedThrough` scope. Returns `Ok(None)` when the caller lacks read access
/// to that signal or when all requested services are outside scope, matching
/// Node's `getTraceHealthLogFilter` (`TelemetryAPI.ts:1958-1979`).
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

pub(super) async fn traces_health(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, span_scope) =
        authorize_guarded_read(&h, Some(&b), SIG_TRACE.table, "Invalid Project ID").await?;
    let safe = copy_safe_json_value(&b);
    let body = safe.as_object().cloned().unwrap_or_default();

    let service_id = body
        .get("serviceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let Some(ref sid) = service_id {
        if Uuid::parse_str(sid).is_err() {
            return Err(AnalyticsApiError::BadData("Invalid serviceId".into()));
        }
    }

    let requested = service_id.map(|sid| vec![sid]).or_else(|| {
        extract_opt_string_vec(&body, "serviceIds")
            .or_else(|| extract_opt_string_vec(&body, "telemetryServiceIds"))
    });
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let span_filter = span_scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let now = Utc::now();
    let end = body
        .get("endTime")
        .or_else(|| body.get("endsAt"))
        .or_else(|| body.get("endDate"))
        .and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or(now);
    let raw_start = body
        .get("startTime")
        .or_else(|| body.get("startsAt"))
        .or_else(|| body.get("startDate"))
        .and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or_else(|| end - ChronoDuration::hours(1));
    let start = if end - raw_start > ChronoDuration::hours(24) {
        end - ChronoDuration::hours(24)
    } else {
        raw_start
    };

    if span_filter.denies_all() {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "startTime": start.to_rfc3339_opts(SecondsFormat::Millis, true),
                "endTime": end.to_rfc3339_opts(SecondsFormat::Millis, true),
                "samplePercent": 100,
                "spanCount": 0,
                "traceCount": 0,
                "orphanSpanShare": Value::Null,
                "singleSpanTraceShare": Value::Null,
                "logCount": 0,
                "logsLinkedShare": Value::Null,
                "hints": [],
            })),
        )
            .into_response());
    }

    let log_filter = optional_secondary_signal_filter(
        &h,
        &b,
        SIG_LOG,
        requested.as_deref(),
        excluded.as_deref(),
    )
    .await?;

    let db = st.client.database();

    // 1. Span health stats (count, distinct traces, orphan spans, single-span traces)
    let mut span_stmt = Statement::from_sql(
        "SELECT count() AS spanCount, uniqExact(traceId) AS traceCount, \
         countIf(isNotNull(parentSpanId) AND parentSpanId != '' AND isRootSpan = false) AS childSpanCount \
         FROM ",
    );
    span_stmt.push_identifier(db);
    span_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    span_stmt.push_param(ChParamType::String, project_id.clone());
    span_stmt.push_sql(" AND startTime >= ");
    span_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    span_stmt.push_sql(" AND startTime <= ");
    span_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    span_stmt.push_sql(" AND retentionDate >= now()");
    span_filter.append_to_statement(&mut span_stmt, "primaryEntityId");

    let mut single_stmt = Statement::from_sql(
        "SELECT countIf(cnt = 1) AS singleSpanTraces, count() AS totalTraces FROM (\
         SELECT traceId, count() AS cnt FROM ",
    );
    single_stmt.push_identifier(db);
    single_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    single_stmt.push_param(ChParamType::String, project_id.clone());
    single_stmt.push_sql(" AND startTime >= ");
    single_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    single_stmt.push_sql(" AND startTime <= ");
    single_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    single_stmt.push_sql(" AND retentionDate >= now()");
    span_filter.append_to_statement(&mut single_stmt, "primaryEntityId");
    single_stmt.push_sql(" GROUP BY traceId LIMIT 100000)");

    // 2. Log linkage stats (only queried when caller holds LogItemV3 read scope)
    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let log_fut = async {
        let Some(ref lf) = log_filter else {
            return Ok(Vec::new());
        };
        let mut log_stmt = Statement::from_sql(
            "SELECT count() AS logCount, \
             countIf(isNotNull(traceId) AND traceId != '') AS linkedLogs FROM ",
        );
        log_stmt.push_identifier(db);
        log_stmt.push_sql(".LogItemV3 WHERE projectId = ");
        log_stmt.push_param(ChParamType::String, project_id.clone());
        log_stmt.push_sql(" AND time >= ");
        log_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        log_stmt.push_sql(" AND time <= ");
        log_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        log_stmt.push_sql(" AND retentionDate >= now()");
        lf.append_to_statement(&mut log_stmt, "primaryEntityId");
        st.client.query_statement_json_values(&log_stmt, &qs).await
    };

    let (span_rows, single_rows, log_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&span_stmt, &qs),
        st.client.query_statement_json_values(&single_stmt, &qs),
        log_fut,
    )?;

    let span_count = span_rows
        .first()
        .map(|r| json_to_u64(r.get("spanCount")))
        .unwrap_or(0);
    let trace_count = span_rows
        .first()
        .map(|r| json_to_u64(r.get("traceCount")))
        .unwrap_or(0);
    let single_traces = single_rows
        .first()
        .map(|r| json_to_u64(r.get("singleSpanTraces")))
        .unwrap_or(0);
    let total_traces_sampled = single_rows
        .first()
        .map(|r| json_to_u64(r.get("totalTraces")))
        .unwrap_or(0);
    let log_count = log_rows
        .first()
        .map(|r| json_to_u64(r.get("logCount")))
        .unwrap_or(0);
    let linked_logs = log_rows
        .first()
        .map(|r| json_to_u64(r.get("linkedLogs")))
        .unwrap_or(0);

    let single_span_trace_share = if total_traces_sampled > 0 {
        Some((((single_traces as f64) / (total_traces_sampled as f64)) * 1000.0).round() / 1000.0)
    } else {
        None
    };
    let logs_linked_share = if log_count > 0 {
        Some((((linked_logs as f64) / (log_count as f64)) * 1000.0).round() / 1000.0)
    } else {
        None
    };

    let mut hints: Vec<&'static str> = Vec::new();
    if single_span_trace_share.is_some_and(|s| s >= 0.8 && trace_count >= 10) {
        hints.push("OneSpanTraces");
    }
    if logs_linked_share.is_some_and(|s| s < 0.1 && log_count >= 10) {
        hints.push("UnlinkedLogs");
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "startTime": start.to_rfc3339_opts(SecondsFormat::Millis, true),
            "endTime": end.to_rfc3339_opts(SecondsFormat::Millis, true),
            "samplePercent": 100,
            "spanCount": span_count,
            "traceCount": trace_count,
            "orphanSpanShare": Value::Null,
            "singleSpanTraceShare": single_span_trace_share,
            "logCount": log_count,
            "logsLinkedShare": logs_linked_share,
            "hints": hints,
        })),
    )
        .into_response())
}

pub(super) async fn traces_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let defaults = build_default_facet_keys(&["primaryEntityId"], &["statusCode", "kind", "name"]);
    run_signal_facets(st, h, b, SIG_TRACE, &defaults, 1).await
}

pub(super) async fn traces_analytics(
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

/// The sessions a scope's spans belong to in a window, the spans read and, asked with
/// `countInstalls` (a mobile app's Overview), the installs: one row, from the filters every
/// other trace read takes (Node's `TraceAggregationService.getSessionCount`).
///
/// `uniqIf`, not `uniqExactIf`, as Node counts them: exact while a window holds fewer than
/// 65,536 values and within about a percent beyond, in a fixed amount of memory, where an exact
/// count of a busy app's month would hold every session id at once. An install is read as a
/// crash's occurrence names it (`STORED_APP_INSTALL_SQL`), so the crash-free installs share
/// divides two counts made the same way.
pub(super) async fn traces_session_count(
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

pub(super) async fn traces_monitor_preview(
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

// ============================================================================
// LLM Observability Endpoints (metric-usage, usage, setup-check)
// ============================================================================

pub(super) fn llm_metric_dim_expr(dimension: &str) -> Option<&'static str> {
    match dimension {
        "model" => Some("if(attributes['gen_ai.request.model'] != '', attributes['gen_ai.request.model'], attributes['model'])"),
        "provider" => Some("if(attributes['gen_ai.system'] != '', attributes['gen_ai.system'], attributes['gen_ai.provider.name'])"),
        "employee" => Some("if(attributes['user.email'] != '', attributes['user.email'], attributes['user.id'])"),
        "team" => Some("attributes['team']"),
        "service" => Some("primaryEntityId"),
        _ => None,
    }
}

pub(super) fn llm_span_dim_expr(dimension: &str) -> Option<&'static str> {
    match dimension {
        "model" => Some("coalesce(llmRequestModel, llmResponseModel, '')"),
        "provider" => Some("coalesce(llmSystem, '')"),
        "employee" => Some("coalesce(llmUserEmail, llmUserId, '')"),
        "team" => Some("coalesce(llmTeam, '')"),
        "service" => Some("primaryEntityId"),
        _ => None,
    }
}

pub(super) async fn llm_metric_usage(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_METRIC, 7 * 24).await?;
    let dimension = req
        .body
        .get("dimension")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let dim_expr = llm_metric_dim_expr(dimension);

    let mut stmt = Statement::new();
    if let Some(d) = dim_expr {
        stmt.push_sql(&format!("SELECT {d} AS grp, "));
    } else {
        stmt.push_sql("SELECT '' AS grp, ");
    }
    stmt.push_sql(
        "sumIf(toFloat64(coalesce(value, sum, 0)), \
           (name = 'gen_ai.client.token.usage' AND attributes['gen_ai.token.type'] = 'input') \
           OR name LIKE '%input_tokens%') AS inputTokens, \
         sumIf(toFloat64(coalesce(value, sum, 0)), \
           (name = 'gen_ai.client.token.usage' AND attributes['gen_ai.token.type'] = 'output') \
           OR name LIKE '%output_tokens%') AS outputTokens, \
         sumIf(toFloat64(coalesce(value, sum, 0)), name LIKE '%cost%') AS costUsd, \
         countIf(name LIKE '%cost%') AS costPoints, \
         countIf(name LIKE '%token%') AS tokenPoints FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req)?;
    stmt.push_sql(" AND (name LIKE 'gen_ai.%' OR name LIKE 'claude_code.%' OR name LIKE 'codex.%' OR name LIKE 'gemini_cli.%' OR name LIKE 'cursor.%' OR name LIKE 'copilot.%')");
    stmt.push_sql(
        " GROUP BY grp ORDER BY (inputTokens + outputTokens) DESC, costUsd DESC LIMIT 201",
    );

    let mut rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let truncated = rows.len() > 200;
    if truncated {
        rows.truncate(200);
    }

    let mut tot_in = 0.0f64;
    let mut tot_out = 0.0f64;
    let mut tot_cost = 0.0f64;
    let mut any_cost = false;
    let mut any_tokens = false;
    let mut groups = Vec::new();

    for o in rows.iter().filter_map(Value::as_object) {
        let inp = json_to_f64(o.get("inputTokens"));
        let out = json_to_f64(o.get("outputTokens"));
        let cost = json_to_f64(o.get("costUsd"));
        let has_cost = json_to_u64(o.get("costPoints")) > 0;
        let has_tokens = json_to_u64(o.get("tokenPoints")) > 0;
        tot_in += inp;
        tot_out += out;
        tot_cost += cost;
        any_cost |= has_cost;
        any_tokens |= has_tokens;
        if dim_expr.is_some() {
            groups.push(json!({
                "key": o.get("grp").and_then(Value::as_str).unwrap_or(""),
                "inputTokens": inp.round() as u64,
                "outputTokens": out.round() as u64,
                "costUsd": cost,
                "hasCost": has_cost,
                "hasTokens": has_tokens,
            }));
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "totals": {
                "inputTokens": tot_in.round() as u64,
                "outputTokens": tot_out.round() as u64,
                "costUsd": tot_cost,
                "hasCost": any_cost,
                "hasTokens": any_tokens,
            },
            "groups": groups,
            "truncated": truncated,
        })),
    )
        .into_response())
}

pub(super) async fn llm_usage(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_TRACE, 7 * 24).await?;
    let dimension = req
        .body
        .get("dimension")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let dim_expr = llm_span_dim_expr(dimension);
    let db = st.client.database();

    let mut grp_stmt = Statement::new();
    if let Some(d) = dim_expr {
        grp_stmt.push_sql(&format!("SELECT {d} AS grp, "));
    } else {
        grp_stmt.push_sql("SELECT '' AS grp, ");
    }
    grp_stmt.push_sql(
        "count() AS calls, countIf(statusCode = 2) AS erroredCalls, \
         sum(llmInputTokens) AS inputTokens, sum(llmOutputTokens) AS outputTokens, \
         sum(llmTotalTokens) AS totalTokens, sum(llmCost) AS costUsd FROM ",
    );
    grp_stmt.push_identifier(db);
    grp_stmt.push_sql(".SpanItemV3");
    append_common_where(&mut grp_stmt, SIG_TRACE, &req)?;
    grp_stmt
        .push_sql(" AND isLlmSpan = true GROUP BY grp ORDER BY costUsd DESC, calls DESC LIMIT 201");

    let mut svc_stmt = Statement::from_sql(
        "SELECT primaryEntityId AS serviceId, count() AS calls, countIf(statusCode = 2) AS erroredCalls, \
         sum(llmInputTokens) AS inputTokens, sum(llmOutputTokens) AS outputTokens, \
         sum(llmTotalTokens) AS totalTokens, sum(llmCost) AS costUsd FROM ",
    );
    svc_stmt.push_identifier(db);
    svc_stmt.push_sql(".SpanItemV3");
    append_common_where(&mut svc_stmt, SIG_TRACE, &req)?;
    svc_stmt.push_sql(" AND isLlmSpan = true GROUP BY primaryEntityId ORDER BY costUsd DESC, calls DESC LIMIT 200");

    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (mut grp_rows, svc_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&grp_stmt, &qs),
        st.client.query_statement_json_values(&svc_stmt, &qs),
    )?;
    let truncated = grp_rows.len() > 200;
    if truncated {
        grp_rows.truncate(200);
    }

    let make_fig = |o: &Map<String, Value>| -> (u64, u64, u64, u64, u64, f64) {
        let calls = json_to_u64(o.get("calls"));
        let err = json_to_u64(o.get("erroredCalls"));
        let inp = json_to_u64(o.get("inputTokens"));
        let out = json_to_u64(o.get("outputTokens"));
        let tot = json_to_u64(o.get("totalTokens")).max(inp.saturating_add(out));
        let cost = json_to_f64(o.get("costUsd"));
        (calls, err, inp, out, tot, cost)
    };

    let mut t_calls = 0u64;
    let mut t_err = 0u64;
    let mut t_in = 0u64;
    let mut t_out = 0u64;
    let mut t_tot = 0u64;
    let mut t_cost = 0.0f64;
    let mut groups = Vec::new();

    for o in grp_rows.iter().filter_map(Value::as_object) {
        let (calls, err, inp, out, tot, cost) = make_fig(o);
        t_calls = t_calls.saturating_add(calls);
        t_err = t_err.saturating_add(err);
        t_in = t_in.saturating_add(inp);
        t_out = t_out.saturating_add(out);
        t_tot = t_tot.saturating_add(tot);
        t_cost += cost;
        if dim_expr.is_some() {
            groups.push(json!({
                "key": o.get("grp").and_then(Value::as_str).unwrap_or(""),
                "calls": calls,
                "erroredCalls": err,
                "inputTokens": inp,
                "outputTokens": out,
                "totalTokens": tot,
                "costUsd": cost,
                "tokenSource": if tot > 0 { "calls" } else { "none" },
                "costSource": if cost > 0.0 { "calls" } else { "none" },
            }));
        }
    }

    let services: Vec<Value> = svc_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let (calls, err, inp, out, tot, cost) = make_fig(o);
            json!({
                "serviceId": o.get("serviceId").and_then(Value::as_str).unwrap_or(""),
                "calls": calls,
                "erroredCalls": err,
                "inputTokens": inp,
                "outputTokens": out,
                "totalTokens": tot,
                "costUsd": cost,
                "tokenSource": if tot > 0 { "calls" } else { "none" },
                "costSource": if cost > 0.0 { "calls" } else { "none" },
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "totals": {
                "calls": t_calls,
                "erroredCalls": t_err,
                "inputTokens": t_in,
                "outputTokens": t_out,
                "totalTokens": t_tot,
                "costUsd": t_cost,
                "tokenSource": if t_tot > 0 { "calls" } else { "none" },
                "costSource": if t_cost > 0.0 { "calls" } else { "none" },
            },
            "groups": groups,
            "services": services,
            "metricsLeftOut": false,
            "truncated": truncated,
        })),
    )
        .into_response())
}

pub(super) async fn llm_setup_check(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, span_scope) =
        authorize_guarded_read(&h, Some(&b), SIG_TRACE.table, "Invalid Project ID").await?;
    let safe = copy_safe_json_value(&b);
    let body = safe.as_object().cloned().unwrap_or_default();
    let requested = extract_opt_string_vec(&body, "serviceIds")
        .or_else(|| extract_opt_string_vec(&body, "telemetryServiceIds"))
        .or_else(|| {
            body.get("serviceId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_string()])
        });
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let span_filter = span_scope.to_service_filter(requested.as_deref(), excluded.as_deref());
    let metric_filter = optional_secondary_signal_filter(
        &h,
        &b,
        SIG_METRIC,
        requested.as_deref(),
        excluded.as_deref(),
    )
    .await?;

    let now = Utc::now();
    let recent_start = now - ChronoDuration::hours(24);
    let db = st.client.database();
    let qs = QuerySettings::interactive().with_bound_scan_memory(true);

    let span_queries_fut = async {
        if span_filter.denies_all() {
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        }
        let mut apps_stmt = Statement::from_sql(
            "SELECT count() AS callsRecently, max(startTime) AS newestCallAt, \
             countIf(llmCallKind = 'answer') AS answersRecently, \
             countIf(llmCallKind = 'answer' AND llmUserMessagePreview != '') AS answersWithContent \
             FROM ",
        );
        apps_stmt.push_identifier(db);
        apps_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
        apps_stmt.push_param(ChParamType::String, project_id.clone());
        apps_stmt.push_sql(" AND startTime >= ");
        apps_stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(recent_start),
        );
        apps_stmt.push_sql(" AND retentionDate >= now() AND isLlmSpan = true");
        span_filter.append_to_statement(&mut apps_stmt, "primaryEntityId");

        let mut svc_stmt = Statement::from_sql(
            "SELECT primaryEntityId AS serviceId, count() AS calls, max(startTime) AS newestAt FROM ",
        );
        svc_stmt.push_identifier(db);
        svc_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
        svc_stmt.push_param(ChParamType::String, project_id.clone());
        svc_stmt.push_sql(" AND startTime >= ");
        svc_stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(recent_start),
        );
        svc_stmt.push_sql(" AND retentionDate >= now() AND isLlmSpan = true");
        span_filter.append_to_statement(&mut svc_stmt, "primaryEntityId");
        svc_stmt.push_sql(" GROUP BY primaryEntityId ORDER BY calls DESC LIMIT 50");

        let mut prov_stmt =
            Statement::from_sql("SELECT coalesce(llmSystem, '') AS name, count() AS calls FROM ");
        prov_stmt.push_identifier(db);
        prov_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
        prov_stmt.push_param(ChParamType::String, project_id.clone());
        prov_stmt.push_sql(" AND startTime >= ");
        prov_stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(recent_start),
        );
        prov_stmt.push_sql(" AND retentionDate >= now() AND isLlmSpan = true");
        span_filter.append_to_statement(&mut prov_stmt, "primaryEntityId");
        prov_stmt.push_sql(" GROUP BY name HAVING name != '' ORDER BY calls DESC LIMIT 50");

        tokio::try_join!(
            st.client.query_statement_json_values(&apps_stmt, &qs),
            st.client.query_statement_json_values(&svc_stmt, &qs),
            st.client.query_statement_json_values(&prov_stmt, &qs),
        )
    };

    let met_fut = async {
        let Some(ref mf) = metric_filter else {
            return Ok(Vec::new());
        };
        let mut met_stmt = Statement::from_sql(
            "SELECT multiIf(\
               startsWith(name, 'claude_code.'), 'claude-code', \
               startsWith(name, 'codex.'), 'codex', \
               startsWith(name, 'gemini_cli.'), 'gemini-cli', \
               startsWith(name, 'cursor.'), 'cursor', \
               startsWith(name, 'copilot.'), 'copilot', \
               'genai') AS source, count() AS points, max(time) AS newestAt FROM ",
        );
        met_stmt.push_identifier(db);
        met_stmt.push_sql(".MetricItemV3 WHERE projectId = ");
        met_stmt.push_param(ChParamType::String, project_id.clone());
        met_stmt.push_sql(" AND time >= ");
        met_stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(recent_start),
        );
        met_stmt.push_sql(
            " AND retentionDate >= now() AND (startsWith(name, 'gen_ai.') OR startsWith(name, 'claude_code.') \
             OR startsWith(name, 'codex.') OR startsWith(name, 'gemini_cli.') \
             OR startsWith(name, 'cursor.') OR startsWith(name, 'copilot.'))",
        );
        mf.append_to_statement(&mut met_stmt, "primaryEntityId");
        met_stmt.push_sql(" GROUP BY source");
        st.client.query_statement_json_values(&met_stmt, &qs).await
    };

    let ((apps_r, svc_r, prov_r), met_r) = tokio::try_join!(span_queries_fut, met_fut)?;

    let a_obj = apps_r.first().and_then(Value::as_object);
    let calls_recently = a_obj.map_or(0, |o| json_to_u64(o.get("callsRecently")));
    let newest_call_at = if calls_recently > 0 {
        a_obj
            .and_then(|o| o.get("newestCallAt"))
            .map(|v| Value::String(format_bucket_iso(Some(v))))
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };

    let services: Vec<Value> = svc_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "serviceId": o.get("serviceId").and_then(Value::as_str).unwrap_or(""),
                "calls": json_to_u64(o.get("calls")),
                "newestAt": format_bucket_iso(o.get("newestAt")),
            })
        })
        .collect();
    let providers: Vec<Value> = prov_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "name": o.get("name").and_then(Value::as_str).unwrap_or(""),
                "calls": json_to_u64(o.get("calls")),
            })
        })
        .collect();
    let metrics: Vec<Value> = met_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "source": o.get("source").and_then(Value::as_str).unwrap_or("genai"),
                "points": json_to_u64(o.get("points")),
                "newestAt": format_bucket_iso(o.get("newestAt")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "checkedAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
            "apps": {
                "callsInWindow": Value::Null,
                "callsRecently": calls_recently,
                "newestCallAt": newest_call_at,
                "services": services,
                "providers": providers,
                "answersRecently": a_obj.map_or(0, |o| json_to_u64(o.get("answersRecently"))),
                "answersWithContent": a_obj.map_or(0, |o| json_to_u64(o.get("answersWithContent"))),
                "contentInLogs": Value::Null,
                "uninstrumented": Value::Null,
            },
            "metrics": metrics,
            "connections": [],
        })),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llm_dimension_expressions_cover_every_dimension() {
        for dim in ["model", "provider", "employee", "team", "service"] {
            assert!(llm_metric_dim_expr(dim).is_some(), "metric dim {dim}");
            assert!(llm_span_dim_expr(dim).is_some(), "span dim {dim}");
        }
        assert!(llm_metric_dim_expr("none").is_none());
        assert!(llm_span_dim_expr("none").is_none());
    }
}
