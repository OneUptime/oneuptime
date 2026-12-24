//! Telemetry logs query, export, histogram, facet, and preview handlers.

use super::*;

// ============================================================================
// Logs Endpoints
// ============================================================================

pub(super) async fn logs_histogram(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_LOG).await?;
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let tz = bucket_timezone_opt(&req.body, bucket_mins);
    let bucket_expr = bucket_sql_expr(SIG_LOG.ts_col, bucket_mins, tz.as_deref());

    let mut stmt = Statement::from_sql(format!(
        "SELECT {bucket_expr} AS {BUCKET}, severityText AS severity, count() AS count FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    append_log_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref());
    stmt.push_sql(&format!(
        " GROUP BY {BUCKET}, severity ORDER BY {BUCKET} ASC LIMIT 10000"
    ));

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
            let sev = o
                .get("severity")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Unspecified");
            json!({
                "time": format_bucket_iso(o.get(BUCKET)),
                "severity": sev,
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();

    let mut resp = Map::new();
    resp.insert("buckets".into(), Value::Array(buckets));
    resp.insert("bucketSizeInMinutes".into(), json!(bucket_mins));
    if let Some(t) = tz {
        resp.insert("bucketTimezone".into(), json!(t));
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

pub(super) async fn logs_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let defaults = build_default_facet_keys(&["severityText", "primaryEntityId"], &[]);
    run_signal_facets(st, h, b, SIG_LOG, &defaults, 1).await
}

pub(super) fn push_group_field_expr(
    stmt: &mut Statement,
    table_name: &str,
    field: &str,
) -> Result<(), AnalyticsApiError> {
    let norm = normalize_facet_key(field);
    if resource_facet_service_type(norm).is_some() || norm == "primaryEntityId" {
        stmt.push_sql("toString(primaryEntityId)");
        return Ok(());
    }
    let table = find_ch_table(table_name);
    let is_col =
        table.is_some_and(|t| t.find_column(norm).is_some()) && bare_identifier(norm).is_ok();
    if is_col {
        stmt.push_sql(&format!("toString({norm})"));
    } else {
        validate_attribute_key(norm)?;
        stmt.push_sql("attributes[");
        stmt.push_text_param(norm, ParamOptions::plain());
        stmt.push_sql("]");
    }
    Ok(())
}

/// Appends dimension-implied `primaryEntityType` predicates for virtual resource
/// dimensions (`hostId`, `kubernetesClusterId`, ...) and the canonical `primaryEntityId`
/// Services dimension (`TraceAggregationService.ts:2760`, `LogAggregationService.ts`).
pub(super) fn append_group_by_dimension_filters(stmt: &mut Statement, fields: &[String]) {
    for field in fields {
        let norm = normalize_facet_key(field);
        if let Some(service_type) = resource_facet_service_type(norm) {
            append_primary_entity_type_is(stmt, service_type, false);
        } else if norm == "primaryEntityId" {
            append_primary_entity_type_is_service(stmt, false);
        }
    }
}

pub(super) async fn logs_analytics(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_LOG).await?;
    let chart_type = req
        .body
        .get("chartType")
        .and_then(Value::as_str)
        .unwrap_or("timeseries");
    let aggregation = req
        .body
        .get("aggregation")
        .or_else(|| req.body.get("aggregationType"))
        .and_then(Value::as_str)
        .unwrap_or("count")
        .to_ascii_lowercase();
    let agg_field = req
        .body
        .get("aggregationField")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let needs_field = matches!(
        aggregation.as_str(),
        "sum" | "avg" | "p50" | "p90" | "p95" | "p99" | "min" | "max"
    );
    if needs_field && agg_field.is_none() && req.body.get("aggregation").is_some() {
        return Err(AnalyticsApiError::BadData(format!(
            "aggregationField is required for {aggregation} aggregation"
        )));
    }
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

    let mut agg_stmt = Statement::new();
    match aggregation.as_str() {
        "unique" => {
            if let Some(f) = agg_field {
                agg_stmt.push_sql("uniqExact(");
                push_group_field_expr(&mut agg_stmt, SIG_LOG.table, f)?;
                agg_stmt.push_sql(")");
            } else {
                agg_stmt.push_sql("uniqExact(body)");
            }
        }
        "sum" | "avg" | "min" | "max" | "p50" | "p90" | "p95" | "p99" => {
            let f = agg_field.unwrap_or("severityNumber");
            let fn_name = match aggregation.as_str() {
                "sum" => "sum",
                "avg" => "avg",
                "min" => "min",
                "max" => "max",
                "p50" => "quantile(0.50)",
                "p90" => "quantile(0.90)",
                "p95" => "quantile(0.95)",
                _ => "quantile(0.99)",
            };
            let table = find_ch_table(SIG_LOG.table);
            let is_numeric_col = matches!(
                f,
                "severityNumber"
                    | "durationUnixNano"
                    | "statusCode"
                    | "value"
                    | "count"
                    | "sum"
                    | "min"
                    | "max"
            ) && table.is_some_and(|t| t.find_column(f).is_some())
                && bare_identifier(f).is_ok();
            if is_numeric_col {
                agg_stmt.push_sql(&format!("{fn_name}({f})"));
            } else {
                agg_stmt.push_sql(&format!("{fn_name}(toFloat64OrZero("));
                push_group_field_expr(&mut agg_stmt, SIG_LOG.table, f)?;
                agg_stmt.push_sql("))");
            }
        }
        _ => {
            agg_stmt.push_sql("count()");
        }
    }

    match chart_type {
        "toplist" => {
            let field = group_by
                .first()
                .map(String::as_str)
                .unwrap_or("severityText");
            let mut stmt = Statement::from_sql("SELECT ");
            push_group_field_expr(&mut stmt, SIG_LOG.table, field)?;
            stmt.push_sql(" AS value, ");
            stmt.append(&agg_stmt);
            stmt.push_sql(" AS count FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".LogItemV3");
            append_common_where(&mut stmt, SIG_LOG, &req)?;
            append_group_by_dimension_filters(&mut stmt, &[field.to_string()]);
            append_log_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref());
            stmt.push_sql(&format!(
                " GROUP BY value ORDER BY count DESC LIMIT {limit}"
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
                        "count": json_to_f64(o.get("count")),
                    })
                })
                .collect();
            Ok((StatusCode::OK, Json(json!({ "data": data }))).into_response())
        }
        "table" => {
            let mut stmt = Statement::from_sql("SELECT ");
            stmt.append(&agg_stmt);
            stmt.push_sql(" AS count");
            for (idx, g) in group_by.iter().enumerate() {
                stmt.push_sql(", ");
                push_group_field_expr(&mut stmt, SIG_LOG.table, g)?;
                stmt.push_sql(&format!(" AS g_{idx}"));
            }
            stmt.push_sql(" FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".LogItemV3");
            append_common_where(&mut stmt, SIG_LOG, &req)?;
            append_group_by_dimension_filters(&mut stmt, &group_by);
            append_log_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref());
            if !group_by.is_empty() {
                stmt.push_sql(" GROUP BY ");
                for idx in 0..group_by.len() {
                    if idx > 0 {
                        stmt.push_sql(", ");
                    }
                    stmt.push_sql(&format!("g_{idx}"));
                }
            }
            stmt.push_sql(&format!(" ORDER BY count DESC LIMIT {limit}"));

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
                        "count": json_to_f64(o.get("count")),
                    })
                })
                .collect();
            Ok((StatusCode::OK, Json(json!({ "data": data }))).into_response())
        }
        _ => {
            let bucket_expr = bucket_sql_expr(SIG_LOG.ts_col, bucket_mins, tz.as_deref());
            let mut stmt = Statement::from_sql(format!("SELECT {bucket_expr} AS {BUCKET}, "));
            stmt.append(&agg_stmt);
            stmt.push_sql(" AS count");
            for (idx, g) in group_by.iter().enumerate() {
                stmt.push_sql(", ");
                push_group_field_expr(&mut stmt, SIG_LOG.table, g)?;
                stmt.push_sql(&format!(" AS g_{idx}"));
            }
            stmt.push_sql(" FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".LogItemV3");
            append_common_where(&mut stmt, SIG_LOG, &req)?;
            append_group_by_dimension_filters(&mut stmt, &group_by);
            append_log_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref());
            stmt.push_sql(&format!(" GROUP BY {BUCKET}"));
            for idx in 0..group_by.len() {
                stmt.push_sql(&format!(", g_{idx}"));
            }
            stmt.push_sql(&format!(" ORDER BY {BUCKET} ASC LIMIT 10000"));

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
                        "time": format_bucket_iso(o.get(BUCKET)),
                        "count": json_to_f64(o.get("count")),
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

/// Ordered normalization rules for Logs Insights error pattern clustering
/// (`Common/Utils/Telemetry/LogErrorPattern.ts:LOG_ERROR_PATTERN_RULES`).
/// Order is load-bearing: timestamps before numbers, URLs before emails/IPs,
/// 16+ char hex tokens before numbers, numbers before whitespace collapse.
pub(super) const LOG_ERROR_PATTERN_RULES: &[(&str, &str)] = &[
    (
        r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:?\d{2})?",
        "<timestamp>",
    ),
    (
        r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}",
        "<uuid>",
    ),
    (r#"[a-zA-Z][a-zA-Z0-9+.-]*://[^\s"'<>]+"#, "<url>"),
    (r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}", "<email>"),
    (r"\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}", "<ip>"),
    (r"\b[0-9a-fA-F]{16,}\b", "<hex>"),
    (r"\d+(\.\d+)?", "<num>"),
    (r"\s+", " "),
];

/// Maximum Unicode code-point length of a normalized error pattern (`LogErrorPattern.ts`).
pub(super) const LOG_ERROR_PATTERN_MAX_LENGTH: usize = 300;
const LOG_ERROR_PATTERN_PREFILTER_RUN_LIMIT: usize = 8;
const LOG_ERROR_PATTERN_PREFILTER_MIN_RUN_LENGTH: usize = 3;

/// Appends the parameterized ClickHouse error-pattern clustering expression
/// (`LogErrorPatternSql.ts:buildLogErrorPatternExpression`):
/// `trimBoth(substringUTF8(trimBoth(replaceRegexpAll(...ifNull(body, '')...)), 1, 300))`.
pub(super) fn append_log_error_pattern_expr(stmt: &mut Statement) {
    stmt.push_sql("trimBoth(substringUTF8(trimBoth(");
    for _ in LOG_ERROR_PATTERN_RULES {
        stmt.push_sql("replaceRegexpAll(");
    }
    stmt.push_sql("ifNull(body, '')");
    for &(pattern, replacement) in LOG_ERROR_PATTERN_RULES {
        stmt.push_sql(", ");
        stmt.push_text_param(pattern, ParamOptions::plain());
        stmt.push_sql(", ");
        stmt.push_text_param(replacement, ParamOptions::plain());
        stmt.push_sql(")");
    }
    stmt.push_sql(&format!("), 1, {LOG_ERROR_PATTERN_MAX_LENGTH}))"));
}

/// Clamps a caller-supplied error pattern to `LOG_ERROR_PATTERN_MAX_LENGTH` Unicode code points.
pub(super) fn clamp_log_error_pattern(pattern: &str) -> String {
    pattern.chars().take(LOG_ERROR_PATTERN_MAX_LENGTH).collect()
}

/// Extracts literal runs between `<placeholder>` tokens and whitespace that every raw body
/// matching `pattern` must contain verbatim (`LogErrorPattern.ts:getErrorPatternLiteralRuns`, #12267).
pub(super) fn extract_error_pattern_literal_runs(pattern: &str) -> Vec<String> {
    if pattern.is_empty() {
        return Vec::new();
    }
    let bytes = pattern.as_bytes();
    let mut segments: Vec<&str> = Vec::new();
    let mut seg_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_lowercase() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b'>' {
                segments.push(&pattern[seg_start..i]);
                i = j + 1;
                seg_start = i;
                continue;
            }
        }
        i += 1;
    }
    segments.push(&pattern[seg_start..]);

    let mut runs: Vec<String> = Vec::new();
    for segment in segments {
        for token in segment.split_whitespace() {
            if !token.is_empty() {
                runs.push(token.to_string());
            }
        }
    }
    // A pattern at max length may have been truncated mid-placeholder (`... <timest`); drop tail run.
    if pattern.encode_utf16().count() >= LOG_ERROR_PATTERN_MAX_LENGTH {
        runs.pop();
    }
    let mut seen: HashSet<String> = HashSet::new();
    runs.retain(|r| seen.insert(r.clone()));
    runs.sort_by_key(|a| std::cmp::Reverse(a.chars().count()));
    runs
}

/// Appends `AND position(assumeNotNull(body), {run}) > 0` prefilters before regex normalization
/// so ClickHouse skips normalizing non-matching rows (`LogErrorPatternSql.ts`, #12267).
pub(super) fn append_log_error_pattern_prefilter(stmt: &mut Statement, clamped_pattern: &str) {
    let runs: Vec<String> = extract_error_pattern_literal_runs(clamped_pattern)
        .into_iter()
        .filter(|run| run.chars().count() >= LOG_ERROR_PATTERN_PREFILTER_MIN_RUN_LENGTH)
        .take(LOG_ERROR_PATTERN_PREFILTER_RUN_LIMIT)
        .collect();
    for run in runs {
        stmt.push_sql(" AND position(assumeNotNull(body), ");
        stmt.push_text_param(&run, ParamOptions::plain());
        stmt.push_sql(") > 0");
    }
}

fn append_default_error_severity_filter(stmt: &mut Statement, body: &Map<String, Value>) {
    let has_explicit_sev =
        extract_opt_string_vec(body, "severityTexts").is_some_and(|v| !v.is_empty());
    if !has_explicit_sev {
        stmt.push_sql(
            " AND (severityNumber >= 17 OR lower(severityText) IN ('error', 'fatal', 'err', 'crit', 'critical'))",
        );
    }
}

pub(super) async fn logs_error_patterns(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_LOG, 24).await?;
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200);

    let mut stmt = Statement::from_sql("SELECT ");
    append_log_error_pattern_expr(&mut stmt);
    stmt.push_sql(
        " AS pattern, \
         argMax(ifNull(body, ''), time) AS sampleBody, \
         count() AS count, \
         min(time) AS firstSeenAt, \
         max(time) AS lastSeenAt, \
         uniqExact(primaryEntityId) AS resourceCount, \
         groupUniqArray(10)(primaryEntityId) AS resourceIds, \
         groupUniqArray(10)(severityText) AS severities, \
         uniqExactIf(traceId, isNotNull(traceId) AND traceId != '') AS traceCount, \
         groupUniqArrayIf(5)(traceId, isNotNull(traceId) AND traceId != '') AS sampleTraceIds \
         FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    append_log_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref());
    append_default_error_severity_filter(&mut stmt, &req.body);
    stmt.push_sql(&format!(
        " GROUP BY pattern HAVING pattern != '' ORDER BY count DESC LIMIT {limit}"
    ));

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let patterns: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "pattern": o.get("pattern").and_then(Value::as_str).unwrap_or(""),
                "sampleBody": o.get("sampleBody").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
                "firstSeenAt": format_bucket_iso(o.get("firstSeenAt")),
                "lastSeenAt": format_bucket_iso(o.get("lastSeenAt")),
                "resourceCount": json_to_u64(o.get("resourceCount")),
                "resourceIds": o.get("resourceIds").cloned().unwrap_or_else(|| json!([])),
                "severities": o.get("severities").cloned().unwrap_or_else(|| json!([])),
                "traceCount": json_to_u64(o.get("traceCount")),
                "sampleTraceIds": o.get("sampleTraceIds").cloned().unwrap_or_else(|| json!([])),
            })
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "patterns": patterns }))).into_response())
}

pub(super) async fn logs_error_pattern_correlation(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_LOG, 24).await?;
    let raw_pattern = req
        .body
        .get("pattern")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("pattern is required".into()))?
        .to_string();
    let pattern = clamp_log_error_pattern(&raw_pattern);
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let interval_secs = req
        .body
        .get("bucketSizeInSeconds")
        .and_then(Value::as_u64)
        .filter(|&s| s > 0)
        .map(|s| s.clamp(1, 30 * 86_400))
        .unwrap_or_else(|| bucket_mins.saturating_mul(60));
    let db = st.client.database();

    let append_error_scope = |stmt: &mut Statement| -> Result<(), AnalyticsApiError> {
        append_common_where(stmt, SIG_LOG, &req)?;
        append_log_filters(stmt, &req.body, req.hashed_addresses.as_ref());
        append_default_error_severity_filter(stmt, &req.body);
        Ok(())
    };

    let append_pattern_where = |stmt: &mut Statement| -> Result<(), AnalyticsApiError> {
        append_error_scope(stmt)?;
        append_log_error_pattern_prefilter(stmt, &pattern);
        stmt.push_sql(" AND ");
        append_log_error_pattern_expr(stmt);
        stmt.push_sql(" = ");
        stmt.push_text_param(&pattern, ParamOptions::plain());
        Ok(())
    };

    // 1. Timeline
    let mut tl_stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(time, INTERVAL {interval_secs} SECOND) AS {BUCKET}, count() AS count FROM "
    ));
    tl_stmt.push_identifier(db);
    tl_stmt.push_sql(".LogItemV3");
    append_pattern_where(&mut tl_stmt)?;
    tl_stmt.push_sql(&format!(
        " GROUP BY {BUCKET} ORDER BY {BUCKET} ASC LIMIT 1000"
    ));

    // 2. Resources
    let mut res_stmt = Statement::from_sql(
        "SELECT primaryEntityId AS resourceId, coalesce(any(primaryEntityType), '') AS resourceType, \
         count() AS count, max(time) AS lastSeenAt FROM ",
    );
    res_stmt.push_identifier(db);
    res_stmt.push_sql(".LogItemV3");
    append_pattern_where(&mut res_stmt)?;
    res_stmt.push_sql(" GROUP BY primaryEntityId ORDER BY count DESC LIMIT 20");

    // 3. Traces
    let mut tr_stmt = Statement::from_sql(
        "SELECT traceId, count() AS count, max(time) AS lastSeenAt, any(primaryEntityId) AS resourceId FROM ",
    );
    tr_stmt.push_identifier(db);
    tr_stmt.push_sql(".LogItemV3");
    append_pattern_where(&mut tr_stmt)?;
    tr_stmt.push_sql(
        " AND isNotNull(traceId) AND traceId != '' GROUP BY traceId ORDER BY count DESC LIMIT 20",
    );

    // 4. Samples
    let mut samp_stmt = Statement::from_sql(
        "SELECT _id AS logId, time, ifNull(body, '') AS body, severityText, \
         primaryEntityId AS resourceId, coalesce(traceId, '') AS traceId, \
         coalesce(spanId, '') AS spanId FROM ",
    );
    samp_stmt.push_identifier(db);
    samp_stmt.push_sql(".LogItemV3");
    append_pattern_where(&mut samp_stmt)?;
    samp_stmt.push_sql(" ORDER BY time DESC LIMIT 20");

    // 5. Attributes
    let mut attr_stmt =
        Statement::from_sql("SELECT k AS key, attributes[k] AS value, count() AS count FROM ");
    attr_stmt.push_identifier(db);
    attr_stmt.push_sql(".LogItemV3 ARRAY JOIN attributeKeys AS k");
    append_pattern_where(&mut attr_stmt)?;
    attr_stmt.push_sql(" GROUP BY key, value HAVING value != '' ORDER BY count DESC LIMIT 30");

    // 6. Co-occurring patterns restricted to the exact time buckets where the target pattern fired
    // (`LogAggregationService.ts:buildErrorPatternCoOccurrenceStatement`, GLOBAL IN for distributed safety).
    let mut co_stmt = Statement::from_sql("SELECT ");
    append_log_error_pattern_expr(&mut co_stmt);
    co_stmt.push_sql(
        " AS pattern, argMax(ifNull(body, ''), time) AS sampleBody, count() AS count FROM ",
    );
    co_stmt.push_identifier(db);
    co_stmt.push_sql(".LogItemV3");
    append_error_scope(&mut co_stmt)?;
    co_stmt.push_sql(" AND ");
    append_log_error_pattern_expr(&mut co_stmt);
    co_stmt.push_sql(" != ");
    co_stmt.push_text_param(&pattern, ParamOptions::plain());
    co_stmt.push_sql(&format!(
        " AND toStartOfInterval(time, INTERVAL {interval_secs} SECOND) GLOBAL IN \
         (SELECT DISTINCT toStartOfInterval(time, INTERVAL {interval_secs} SECOND) FROM "
    ));
    co_stmt.push_identifier(db);
    co_stmt.push_sql(".LogItemV3");
    append_pattern_where(&mut co_stmt)?;
    co_stmt.push_sql(") GROUP BY pattern HAVING pattern != '' ORDER BY count DESC LIMIT 10");

    // Run each panel concurrently with graceful partial degradation (`getErrorPatternDetail`):
    // a slow/failed panel degrades to empty and is named in `failedReads` instead of failing the page.
    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (tl_res, res_res, tr_res, samp_res, attr_res, co_res) = tokio::join!(
        st.client.query_statement_json_values(&tl_stmt, &qs),
        st.client.query_statement_json_values(&res_stmt, &qs),
        st.client.query_statement_json_values(&tr_stmt, &qs),
        st.client.query_statement_json_values(&samp_stmt, &qs),
        st.client.query_statement_json_values(&attr_stmt, &qs),
        st.client.query_statement_json_values(&co_stmt, &qs),
    );
    let mut failed_reads: Vec<&'static str> = Vec::new();
    let mut unwrap_panel =
        |name: &'static str, res: Result<Vec<Value>, ou_db_ch::ClickHouseError>| -> Vec<Value> {
            match res {
                Ok(rows) => rows,
                Err(err) => {
                    tracing::warn!(
                        panel = name,
                        error = %err,
                        "logs_error_pattern_correlation panel read failed; degrading to empty"
                    );
                    failed_reads.push(name);
                    Vec::new()
                }
            }
        };
    let tl_r = unwrap_panel("timeline", tl_res);
    let res_r = unwrap_panel("resources", res_res);
    let tr_r = unwrap_panel("traces", tr_res);
    let samp_r = unwrap_panel("samples", samp_res);
    let attr_r = unwrap_panel("attributes", attr_res);
    let co_r = unwrap_panel("coOccurringPatterns", co_res);

    let timeline: Vec<Value> = tl_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| json!({ "time": format_bucket_iso(o.get(BUCKET)), "count": json_to_u64(o.get("count")) }))
        .collect();
    let resources: Vec<Value> = res_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "resourceId": o.get("resourceId").and_then(Value::as_str).unwrap_or(""),
                "resourceType": o.get("resourceType").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
                "lastSeenAt": format_bucket_iso(o.get("lastSeenAt")),
            })
        })
        .collect();
    let traces: Vec<Value> = tr_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "traceId": o.get("traceId").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
                "lastSeenAt": format_bucket_iso(o.get("lastSeenAt")),
                "resourceId": o.get("resourceId").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect();
    let samples: Vec<Value> = samp_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "logId": o.get("logId").and_then(Value::as_str).unwrap_or(""),
                "time": format_bucket_iso(o.get("time")),
                "body": o.get("body").and_then(Value::as_str).unwrap_or(""),
                "severityText": o.get("severityText").and_then(Value::as_str).unwrap_or(""),
                "resourceId": o.get("resourceId").and_then(Value::as_str).unwrap_or(""),
                "traceId": o.get("traceId").and_then(Value::as_str).unwrap_or(""),
                "spanId": o.get("spanId").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect();
    let attributes: Vec<Value> = attr_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "key": o.get("key").and_then(Value::as_str).unwrap_or(""),
                "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();
    let co_occurring: Vec<Value> = co_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "pattern": o.get("pattern").and_then(Value::as_str).unwrap_or(""),
                "sampleBody": o.get("sampleBody").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "pattern": pattern,
            "bucketSizeInMinutes": bucket_mins,
            "timeline": timeline,
            "coOccurringPatterns": co_occurring,
            "attributes": attributes,
            "resources": resources,
            "traces": traces,
            "samples": samples,
            "failedReads": failed_reads,
        })),
    )
        .into_response())
}

pub(super) async fn logs_export(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_LOG).await?;
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10_000)
        .clamp(1, 10_000);
    let format = req
        .body
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("json");

    let mut stmt = Statement::from_sql(
        "SELECT time, primaryEntityId, severityText, severityNumber, body, traceId, spanId, attributes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    append_log_filters(&mut stmt, &req.body, req.hashed_addresses.as_ref());
    stmt.push_sql(&format!(" ORDER BY time DESC LIMIT {limit}"));

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::export())
        .await?;

    if format == "csv" {
        let cols = vec![
            "time".into(),
            "primaryEntityId".into(),
            "severityText".into(),
            "severityNumber".into(),
            "body".into(),
            "traceId".into(),
            "spanId".into(),
            "attributes".into(),
        ];
        let csv = rows_to_csv(&cols, &rows);
        return Ok((
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=logs-export.csv",
                ),
            ],
            csv,
        )
            .into_response());
    }

    let payload = serde_json::to_string(&rows).unwrap_or_else(|_| "[]".to_string());
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=logs-export.json",
            ),
        ],
        payload,
    )
        .into_response())
}

pub(super) async fn logs_context(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_LOG).await?;
    let log_id = req
        .body
        .get("logId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let entity_id = req
        .body
        .get("primaryEntityId")
        .or_else(|| req.body.get("serviceId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let anchor = req
        .body
        .get("time")
        .ok_or_else(|| AnalyticsApiError::BadData("time is required for log context".into()))
        .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;
    let count = req
        .body
        .get("count")
        .or_else(|| req.body.get("limit"))
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 20) as usize;
    let session_ids = extract_opt_string_vec(&req.body, "sessionIds").unwrap_or_default();

    // Check caller scope allows reading the requested `primaryEntityId`.
    if let Some(ref eid) = entity_id {
        if !req.service_filter.allows(eid) {
            return Ok((StatusCode::OK, Json(json!({ "before": [], "after": [] }))).into_response());
        }
    }

    let mut before: Vec<Value> = Vec::new();
    let mut after: Vec<Value> = Vec::new();
    let windows_mins = [15i64, 120, 1440];

    for win_m in windows_mins {
        let need_before = before.len() < count;
        let need_after = after.len() < count;
        if !need_before && !need_after {
            break;
        }
        let win_start = anchor - ChronoDuration::minutes(win_m);
        let win_end = anchor + ChronoDuration::minutes(win_m);

        let build_stmt = |is_before: bool| -> Statement {
            let mut stmt = Statement::from_sql(
                "SELECT _id, time, timeUnixNano, primaryEntityId, severityText, severityNumber, \
                 body, traceId, spanId, attributes FROM ",
            );
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".LogItemV3 WHERE projectId = ");
            stmt.push_param(ChParamType::String, req.project_id.clone());
            if let Some(ref eid) = entity_id {
                stmt.push_sql(" AND primaryEntityId = ");
                stmt.push_param(ChParamType::String, eid.clone());
            } else {
                req.service_filter
                    .append_to_statement(&mut stmt, "primaryEntityId");
            }
            if let Some(ref lid) = log_id {
                stmt.push_sql(" AND _id != ");
                stmt.push_text_param(lid, ParamOptions::plain());
            }
            if !session_ids.is_empty() {
                stmt.push_sql(" AND sessionId IN ");
                stmt.push_text_array_param(&session_ids, ParamOptions::plain());
            }
            if is_before {
                stmt.push_sql(" AND time >= ");
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(win_start));
                stmt.push_sql(" AND time <= ");
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(anchor));
            } else {
                stmt.push_sql(" AND time >= ");
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(anchor));
                stmt.push_sql(" AND time <= ");
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(win_end));
            }
            stmt.push_sql(" AND retentionDate >= now()");
            let order_clause = if is_before {
                format!(" ORDER BY time DESC LIMIT {count}")
            } else {
                format!(" ORDER BY time ASC LIMIT {count}")
            };
            stmt.push_sql(&order_clause);
            stmt
        };

        if need_before {
            before = st
                .client
                .query_statement_json_values(&build_stmt(true), &QuerySettings::interactive())
                .await?;
            before.reverse();
        }
        if need_after {
            after = st
                .client
                .query_statement_json_values(&build_stmt(false), &QuerySettings::interactive())
                .await?;
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({ "before": before, "after": after })),
    )
        .into_response())
}

/// Translates a OneUptime drop-filter `filterQuery` expression (`severityText = 'DEBUG'`,
/// `body CONTAINS 'health'`, `attributes['k'] = 'v'`, `AND`/`OR`/`NOT`) into a safe
/// parameterized ClickHouse boolean SQL predicate.
pub(super) fn append_drop_filter_query(
    stmt: &mut Statement,
    filter_query: &str,
) -> Result<(), AnalyticsApiError> {
    let trimmed = filter_query.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    // Split on top-level ` OR ` then ` AND ` (respecting single/double quotes).
    let or_clauses = split_top_level_keyword(trimmed, "OR");
    stmt.push_sql(" AND (");
    for (o_idx, or_clause) in or_clauses.iter().enumerate() {
        if o_idx > 0 {
            stmt.push_sql(" OR ");
        }
        let and_clauses = split_top_level_keyword(or_clause, "AND");
        stmt.push_sql("(");
        for (a_idx, raw_term) in and_clauses.iter().enumerate() {
            if a_idx > 0 {
                stmt.push_sql(" AND ");
            }
            let mut term = raw_term.trim();
            while term.starts_with('(') && term.ends_with(')') {
                term = term[1..term.len() - 1].trim();
            }
            let negated = if let Some(rest) = term
                .strip_prefix("NOT ")
                .or_else(|| term.strip_prefix("not "))
            {
                term = rest.trim();
                true
            } else {
                false
            };
            if negated {
                stmt.push_sql("NOT (");
            }
            append_drop_filter_atom(stmt, term)?;
            if negated {
                stmt.push_sql(")");
            }
        }
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
    Ok(())
}

pub(super) fn split_top_level_keyword<'a>(input: &'a str, kw: &str) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let bytes = input.as_bytes();
    let kw_bytes = kw.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && i > start && i + kw_bytes.len() < bytes.len() {
            let before_ws = bytes[i - 1].is_ascii_whitespace();
            let after_ws = bytes[i + kw_bytes.len()].is_ascii_whitespace();
            if before_ws && after_ws && bytes[i..i + kw_bytes.len()].eq_ignore_ascii_case(kw_bytes)
            {
                parts.push(input[start..i].trim());
                i += kw_bytes.len();
                start = i;
                continue;
            }
        }
        i += 1;
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

pub(super) fn unquote_filter_val(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('"') && t.ends_with('"')))
    {
        return t[1..t.len() - 1].to_string();
    }
    t.to_string()
}

pub(super) fn append_drop_filter_atom(
    stmt: &mut Statement,
    atom: &str,
) -> Result<(), AnalyticsApiError> {
    // Supported operators: `!=`, `=`, `CONTAINS`, `NOT CONTAINS`, `LIKE`, `ILIKE`, `MATCHES`, `:`
    let ops = [
        (" NOT CONTAINS ", "not_contains"),
        (" not contains ", "not_contains"),
        (" CONTAINS ", "contains"),
        (" contains ", "contains"),
        (" ILIKE ", "ilike"),
        (" ilike ", "ilike"),
        (" LIKE ", "like"),
        (" like ", "like"),
        (" MATCHES ", "matches"),
        (" matches ", "matches"),
        ("!=", "neq"),
        ("=", "eq"),
        (":", "eq"),
    ];
    for (sep, kind) in ops {
        if let Some((lhs_raw, rhs_raw)) = atom.split_once(sep) {
            let lhs = lhs_raw.trim();
            let rhs = unquote_filter_val(rhs_raw);
            let col_sql: Option<&'static str> = match lhs {
                "severity" | "severityText" => Some("severityText"),
                "severityNumber" => Some("toString(severityNumber)"),
                "body" | "message" => Some("coalesce(body, '')"),
                "traceId" => Some("coalesce(traceId, '')"),
                "spanId" => Some("coalesce(spanId, '')"),
                "serviceId" | "primaryEntityId" => Some("primaryEntityId"),
                _ => None,
            };
            let attr_key = if col_sql.is_none() {
                if let Some(inner) = lhs
                    .strip_prefix("attributes[")
                    .and_then(|s| s.strip_suffix(']'))
                {
                    Some(unquote_filter_val(inner))
                } else if let Some(rest) = lhs.strip_prefix("attributes.") {
                    Some(rest.to_string())
                } else {
                    Some(lhs.to_string())
                }
            } else {
                None
            };

            let push_lhs = |s: &mut Statement| -> Result<(), AnalyticsApiError> {
                if let Some(c) = col_sql {
                    s.push_sql(c);
                } else if let Some(ref ak) = attr_key {
                    validate_attribute_key(ak)?;
                    s.push_sql("attributes[");
                    s.push_text_param(ak, ParamOptions::plain());
                    s.push_sql("]");
                }
                Ok(())
            };

            match kind {
                "eq" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" = ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                }
                "neq" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" != ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                }
                "contains" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" ILIKE ");
                    stmt.push_text_param(
                        &format!("%{}%", escape_ilike_pattern(&rhs)),
                        ParamOptions::plain(),
                    );
                }
                "not_contains" => {
                    stmt.push_sql("NOT (");
                    push_lhs(stmt)?;
                    stmt.push_sql(" ILIKE ");
                    stmt.push_text_param(
                        &format!("%{}%", escape_ilike_pattern(&rhs)),
                        ParamOptions::plain(),
                    );
                    stmt.push_sql(")");
                }
                "ilike" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" ILIKE ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                }
                "like" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" LIKE ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                }
                "matches" => {
                    stmt.push_sql("match(");
                    push_lhs(stmt)?;
                    stmt.push_sql(", ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                _ => {}
            }
            return Ok(());
        }
    }

    // Bare free-text term matches body.
    stmt.push_sql("coalesce(body, '') ILIKE ");
    stmt.push_text_param(
        &format!("%{}%", escape_ilike_pattern(&unquote_filter_val(atom))),
        ParamOptions::plain(),
    );
    Ok(())
}

pub(super) async fn logs_drop_filter_estimate(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_LOG, 24).await?;
    let filter_query = req
        .body
        .get("filterQuery")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let mut total_stmt = Statement::from_sql("SELECT count() AS totalLogs FROM ");
    total_stmt.push_identifier(st.client.database());
    total_stmt.push_sql(".LogItemV3");
    append_common_where(&mut total_stmt, SIG_LOG, &req)?;
    append_log_filters(&mut total_stmt, &req.body, req.hashed_addresses.as_ref());

    let mut match_stmt = Statement::from_sql("SELECT count() AS matchingLogs FROM ");
    match_stmt.push_identifier(st.client.database());
    match_stmt.push_sql(".LogItemV3");
    append_common_where(&mut match_stmt, SIG_LOG, &req)?;
    append_log_filters(&mut match_stmt, &req.body, req.hashed_addresses.as_ref());
    append_drop_filter_query(&mut match_stmt, &filter_query)?;

    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (total_rows, match_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&total_stmt, &qs),
        st.client.query_statement_json_values(&match_stmt, &qs),
    )?;
    let total_logs = total_rows
        .first()
        .map(|r| json_to_u64(r.get("totalLogs")))
        .unwrap_or(0);
    let matching_logs = match_rows
        .first()
        .map(|r| json_to_u64(r.get("matchingLogs")))
        .unwrap_or(0);
    let estimated_reduction_percent = if total_logs > 0 {
        (((matching_logs as f64) / (total_logs as f64)) * 10_000.0).round() / 100.0
    } else {
        0.0
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "totalLogs": total_logs,
            "matchingLogs": matching_logs,
            "estimatedReductionPercent": estimated_reduction_percent,
        })),
    )
        .into_response())
}

/// Maximum consecutive historical windows evaluated in telemetry monitor rule previews
/// (`TelemetryRulePreview.ts:PREVIEW_WINDOW_COUNT`, #7470).
pub(super) const PREVIEW_WINDOW_COUNT: i64 = 144;
/// Maximum preview lookback span in seconds (7 days, `MAX_PREVIEW_RANGE_IN_SECONDS`).
pub(super) const MAX_PREVIEW_RANGE_SECS: i64 = 7 * 24 * 60 * 60;
/// Minimum clamped monitor window in seconds (`MIN_PREVIEW_WINDOW_IN_SECONDS`).
pub(super) const MIN_PREVIEW_WINDOW_SECS: i64 = 5;
/// Maximum clamped monitor window in seconds (`MAX_PREVIEW_WINDOW_IN_SECONDS`).
pub(super) const MAX_PREVIEW_WINDOW_SECS: i64 = 24 * 60 * 60;

/// Computes the 144-window preview range aligned to whole seconds ending at `now`,
/// matching `TelemetryRulePreviewUtil.getRange` (`#7470`).
pub(super) fn compute_preview_range(
    raw_window_secs: i64,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>, i64, i64) {
    let window_secs = if raw_window_secs <= 0 {
        60
    } else {
        raw_window_secs.clamp(MIN_PREVIEW_WINDOW_SECS, MAX_PREVIEW_WINDOW_SECS)
    };
    let window_count = (MAX_PREVIEW_RANGE_SECS / window_secs).clamp(1, PREVIEW_WINDOW_COUNT);
    let end_ts = now.timestamp();
    let start_ts = end_ts - window_count * window_secs;
    let start = DateTime::<Utc>::from_timestamp(start_ts, 0).unwrap_or(now);
    let end = DateTime::<Utc>::from_timestamp(end_ts, 0).unwrap_or(now);
    (start, end, window_secs, window_count)
}

pub(super) async fn run_bucketed_monitor_preview(
    st: &AnalyticsApiState,
    sig: SignalSpec,
    req: &ScopedSignalRequest,
    filter_body: &Map<String, Value>,
    raw_window_secs: i64,
    excluded_fps: &HashSet<String>,
) -> Result<Response, AnalyticsApiError> {
    let (start, end, window_secs, window_count) =
        compute_preview_range(raw_window_secs, Utc::now());
    let start_ts = start.timestamp();
    let max_bucket_idx = window_count.saturating_sub(1);

    let bucket_expr = format!(
        "least({max_bucket_idx}, greatest(0, intDiv(toInt64(toUnixTimestamp({})) - {start_ts}, {window_secs}))) * {window_secs} + {start_ts}",
        sig.ts_col
    );
    let group_by_fp = sig.table == SIG_EXCEPTION.table && !excluded_fps.is_empty();

    let mut stmt = if group_by_fp {
        Statement::from_sql(format!(
            "SELECT {bucket_expr} AS windowStart, fingerprint, count() AS value FROM "
        ))
    } else {
        Statement::from_sql(format!(
            "SELECT {bucket_expr} AS windowStart, count() AS value FROM "
        ))
    };
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(sig.table);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id.clone());
    stmt.push_sql(&format!(" AND {} >= ", sig.ts_col));
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(&format!(" AND {} <= ", sig.ts_col));
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    if sig.has_retention {
        stmt.push_sql(" AND retentionDate >= now()");
    }
    req.service_filter
        .append_to_statement(&mut stmt, sig.resource_col);
    if !req.resource_scopes.is_empty() {
        append_resource_scopes_to_statement(&mut stmt, &req.resource_scopes);
    }
    if let Some(ek) = extract_opt_string_vec(filter_body, "entityKeys").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND hasAny(entityKeys, ");
        stmt.push_text_array_param(&ek, ParamOptions::plain());
        stmt.push_sql(")");
    }
    if let Some(attrs) = filter_body.get("attributes").and_then(Value::as_object) {
        append_attribute_filters(&mut stmt, attrs, validate_attribute_key)?;
    }
    append_signal_filters(&mut stmt, sig, filter_body, req.hashed_addresses.as_ref())?;
    append_originals_only(&mut stmt, sig);
    if group_by_fp {
        stmt.push_sql(" GROUP BY windowStart, fingerprint ORDER BY windowStart ASC");
    } else {
        stmt.push_sql(" GROUP BY windowStart ORDER BY windowStart ASC LIMIT 1000");
    }

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;

    let buckets: Vec<Value> = if group_by_fp {
        let mut per_window: BTreeMap<i64, u64> = BTreeMap::new();
        for row in &rows {
            let Some(o) = row.as_object() else {
                continue;
            };
            let fp = o.get("fingerprint").and_then(Value::as_str).unwrap_or("");
            if excluded_fps.contains(fp) {
                continue;
            }
            let Some(ws) = json_to_i64(o.get("windowStart")) else {
                continue;
            };
            let cnt = json_to_u64(o.get("value"));
            if cnt > 0 {
                *per_window.entry(ws).or_insert(0) += cnt;
            }
        }
        per_window
            .into_iter()
            .filter_map(|(ws, cnt)| {
                let dt = DateTime::<Utc>::from_timestamp(ws, 0)?;
                Some(json!({
                    "time": dt.to_rfc3339_opts(SecondsFormat::Millis, true),
                    "value": cnt,
                }))
            })
            .collect()
    } else {
        rows.iter()
            .filter_map(Value::as_object)
            .map(|o| {
                let ws = json_to_i64(o.get("windowStart"))
                    .and_then(|s| DateTime::<Utc>::from_timestamp(s, 0))
                    .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
                    .unwrap_or_else(|| format_bucket_iso(o.get("time")));
                let cnt = json_to_u64(o.get("value"));
                json!({
                    "time": ws,
                    "value": cnt,
                })
            })
            .collect()
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "buckets": buckets,
            "windowInSeconds": window_secs,
            "startTime": start.to_rfc3339_opts(SecondsFormat::Millis, true),
            "endTime": end.to_rfc3339_opts(SecondsFormat::Millis, true),
        })),
    )
        .into_response())
}

pub(super) async fn logs_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_LOG).await?;
    let monitor_obj = req
        .body
        .get("logMonitor")
        .and_then(Value::as_object)
        .unwrap_or(&req.body);
    let window_secs = monitor_obj
        .get("lastXSecondsOfLogs")
        .and_then(Value::as_i64)
        .unwrap_or(60);
    let empty_fps = HashSet::new();
    run_bucketed_monitor_preview(&st, SIG_LOG, &req, monitor_obj, window_secs, &empty_fps).await
}
