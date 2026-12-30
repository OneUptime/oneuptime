//! `POST /telemetry/traces/health` (`Common/Server/Utils/Telemetry/TraceHealth.ts`
//! and `TraceHealthService.ts`).

use super::*;

const TRACE_HEALTH_DEFAULT_WINDOW_SECS: i64 = 60 * 60;
const TRACE_HEALTH_MAX_WINDOW_SECS: i64 = 24 * 60 * 60;
const TRACE_HEALTH_PARENT_PADDING_SECS: i64 = 5 * 60;
const TRACE_HEALTH_TARGET_SAMPLED_SPANS: u64 = 20_000;

/// Exact Node `TRACE_HEALTH_THRESHOLDS` (`TraceHealth.ts:81-89`).
const MAX_ORPHAN_SPAN_SHARE: f64 = 0.05;
const MAX_SINGLE_SPAN_TRACE_SHARE: f64 = 0.30;
const MIN_LOGS_LINKED_SHARE: f64 = 0.50;

/// OpenTelemetry's all-zero "no trace" id (`TraceHealth.ts:95`).
const INVALID_TRACE_ID: &str = "00000000000000000000000000000000";

fn read_window_edge(
    body: &Map<String, Value>,
    keys: &[&str],
    name: &str,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    let Some(val) = keys.iter().find_map(|k| body.get(*k)) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    if let Some(s) = val.as_str() {
        if s.trim().is_empty() {
            return Ok(None);
        }
    }
    parse_datetime_value(val)
        .map(Some)
        .map_err(|_| AnalyticsApiError::BadData(format!("{name} must be a date")))
}

fn resolve_trace_health_window(
    body: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), AnalyticsApiError> {
    let requested_start =
        read_window_edge(body, &["startTime", "startsAt", "startDate"], "startTime")?;
    let requested_end = read_window_edge(body, &["endTime", "endsAt", "endDate"], "endTime")?;
    let end = requested_end.unwrap_or(now);
    let start = requested_start
        .unwrap_or_else(|| end - ChronoDuration::seconds(TRACE_HEALTH_DEFAULT_WINDOW_SECS));
    if start > end {
        return Err(AnalyticsApiError::BadData(
            "startTime must not be after endTime".into(),
        ));
    }
    let clamped_start = if end - start > ChronoDuration::seconds(TRACE_HEALTH_MAX_WINDOW_SECS) {
        end - ChronoDuration::seconds(TRACE_HEALTH_MAX_WINDOW_SECS)
    } else {
        start
    };
    Ok((clamped_start, end))
}

fn read_trace_health_service_id(body: &Map<String, Value>) -> Result<String, AnalyticsApiError> {
    let Some(raw) = body.get("serviceId").and_then(Value::as_str) else {
        return Err(AnalyticsApiError::BadData(
            "serviceId must be a service id".into(),
        ));
    };
    let trimmed = raw.trim();
    if Uuid::parse_str(trimmed).is_err() {
        return Err(AnalyticsApiError::BadData(
            "serviceId must be a service id".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn pick_trace_health_sample_percent(service_span_count: u64) -> u64 {
    if service_span_count <= TRACE_HEALTH_TARGET_SAMPLED_SPANS {
        return 100;
    }
    let pct = (TRACE_HEALTH_TARGET_SAMPLED_SPANS * 100).div_ceil(service_span_count);
    pct.clamp(1, 100)
}

fn append_start_time_window(stmt: &mut Statement, start: DateTime<Utc>, end: DateTime<Utc>) {
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
}

fn append_trace_sample(stmt: &mut Statement, sample_percent: u64) {
    if sample_percent < 100 {
        stmt.push_sql(&format!(
            " AND cityHash64(traceId) % 100 < {sample_percent}"
        ));
    }
}

fn build_service_span_count_statement(
    db: &str,
    project_id: &str,
    span_filter: &TelemetryServiceFilter,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT count() AS spanCount FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND toStartOfMinute(startTime) >= toStartOfMinute(");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(") AND toStartOfMinute(startTime) <= toStartOfMinute(");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(") AND retentionDate >= now()");
    span_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt
}

fn append_trace_spans_where(
    stmt: &mut Statement,
    project_id: &str,
    padded_start: DateTime<Utc>,
    padded_end: DateTime<Utc>,
    sample_percent: u64,
) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    append_start_time_window(stmt, padded_start, padded_end);
    append_trace_sample(stmt, sample_percent);
    stmt.push_sql(" AND traceId GLOBAL IN service_traces AND retentionDate >= now()");
}

fn build_span_health_statement(
    db: &str,
    project_id: &str,
    span_filter: &TelemetryServiceFilter,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    sample_percent: u64,
) -> Statement {
    let padded_start = start - ChronoDuration::seconds(TRACE_HEALTH_PARENT_PADDING_SECS);
    let padded_end = end + ChronoDuration::seconds(TRACE_HEALTH_PARENT_PADDING_SECS);

    let mut stmt = Statement::from_sql("WITH service_traces AS (SELECT DISTINCT traceId FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    append_start_time_window(&mut stmt, start, end);
    append_trace_sample(&mut stmt, sample_percent);
    span_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" AND retentionDate >= now()) ");

    stmt.push_sql(
        "SELECT sum(serviceSpans) AS spanCount, sum(orphanSpans) AS orphanSpanCount, \
         count() AS traceCount, countIf(spansInTrace = 1) AS singleSpanTraceCount FROM (\
         SELECT traceId, count() AS spansInTrace, countIf(1",
    );
    append_start_time_window(&mut stmt, start, end);
    span_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(") AS serviceSpans, countIf(1");
    append_start_time_window(&mut stmt, start, end);
    span_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(
        " AND ifNull(parentSpanId, '') != '' \
         AND (traceId, assumeNotNull(parentSpanId)) GLOBAL NOT IN (SELECT traceId, spanId FROM ",
    );
    stmt.push_identifier(db);
    stmt.push_sql(".SpanItemV3");
    append_trace_spans_where(
        &mut stmt,
        project_id,
        padded_start,
        padded_end,
        sample_percent,
    );
    stmt.push_sql(")) AS orphanSpans FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".SpanItemV3");
    append_trace_spans_where(
        &mut stmt,
        project_id,
        padded_start,
        padded_end,
        sample_percent,
    );
    stmt.push_sql(" GROUP BY traceId)");
    stmt
}

fn build_log_link_statement(
    db: &str,
    project_id: &str,
    log_filter: &TelemetryServiceFilter,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Statement {
    let mut stmt =
        Statement::from_sql("SELECT count() AS logCount, countIf(ifNull(traceId, '') NOT IN ('', ");
    stmt.push_text_param(INVALID_TRACE_ID, ParamOptions::plain());
    stmt.push_sql(")) AS linkedLogCount FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    log_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" AND retentionDate >= now()");
    stmt
}

fn share(part: u64, whole: u64) -> Option<f64> {
    if whole == 0 {
        None
    } else {
        Some(((part as f64) / (whole as f64)).clamp(0.0, 1.0))
    }
}

fn trace_health_hints(
    orphan_span_share: Option<f64>,
    single_span_trace_share: Option<f64>,
    logs_linked_share: Option<f64>,
) -> Vec<&'static str> {
    let mut hints = Vec::new();
    if orphan_span_share.is_some_and(|s| s > MAX_ORPHAN_SPAN_SHARE) {
        hints.push("MissingParentSpans");
    }
    if single_span_trace_share.is_some_and(|s| s > MAX_SINGLE_SPAN_TRACE_SHARE) {
        hints.push("OneSpanTraces");
    }
    if logs_linked_share.is_some_and(|s| s < MIN_LOGS_LINKED_SHARE) {
        hints.push("UnlinkedLogs");
    }
    hints
}

fn empty_trace_health_response(start: DateTime<Utc>, end: DateTime<Utc>) -> Response {
    (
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
        .into_response()
}

pub(in crate::telemetry_api) async fn traces_health(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, span_scope) =
        authorize_guarded_read(&h, Some(&b), SIG_TRACE.table, "Invalid Project ID").await?;
    let safe = copy_safe_json_value(&b);
    let body = safe.as_object().cloned().unwrap_or_default();

    let service_id = read_trace_health_service_id(&body)?;
    let (start, end) = resolve_trace_health_window(&body, Utc::now())?;

    let requested = vec![service_id];
    let span_filter = span_scope.to_service_filter(Some(&requested), None);
    if span_filter.denies_all() {
        return Ok(empty_trace_health_response(start, end));
    }

    let db = st.client.database();
    let qs = QuerySettings::interactive().with_bound_scan_memory(true);

    // Step 1: fast service span count to choose deterministic trace sample percent.
    let count_stmt = build_service_span_count_statement(db, &project_id, &span_filter, start, end);
    let count_rows = st
        .client
        .query_statement_json_values(&count_stmt, &qs)
        .await?;
    let service_span_count = count_rows
        .first()
        .map(|r| json_to_u64(r.get("spanCount")))
        .unwrap_or(0);
    if service_span_count == 0 {
        return Ok(empty_trace_health_response(start, end));
    }

    let sample_percent = pick_trace_health_sample_percent(service_span_count);
    let log_filter =
        optional_secondary_signal_filter(&h, &b, SIG_LOG, Some(&requested), None).await?;

    // Step 2: run span health (padded +/-5m window across all services in sampled traces)
    // and full log-linkage count concurrently.
    let span_stmt =
        build_span_health_statement(db, &project_id, &span_filter, start, end, sample_percent);
    let log_fut = async {
        let Some(ref lf) = log_filter else {
            return Ok(None);
        };
        let log_stmt = build_log_link_statement(db, &project_id, lf, start, end);
        let rows = st
            .client
            .query_statement_json_values(&log_stmt, &qs)
            .await?;
        let log_count = rows
            .first()
            .map(|r| json_to_u64(r.get("logCount")))
            .unwrap_or(0);
        let linked = rows
            .first()
            .map(|r| json_to_u64(r.get("linkedLogCount")).min(log_count))
            .unwrap_or(0);
        Ok::<Option<(u64, u64)>, ou_db_ch::ClickHouseError>(Some((log_count, linked)))
    };

    let (span_rows, log_counts) = tokio::try_join!(
        st.client.query_statement_json_values(&span_stmt, &qs),
        log_fut,
    )?;

    let span_row = span_rows.first();
    let span_count = span_row
        .map(|r| json_to_u64(r.get("spanCount")))
        .unwrap_or(0);
    let orphan_span_count = span_row
        .map(|r| json_to_u64(r.get("orphanSpanCount")).min(span_count))
        .unwrap_or(0);
    let trace_count = span_row
        .map(|r| json_to_u64(r.get("traceCount")))
        .unwrap_or(0);
    let single_span_trace_count = span_row
        .map(|r| json_to_u64(r.get("singleSpanTraceCount")).min(trace_count))
        .unwrap_or(0);

    let orphan_span_share = share(orphan_span_count, span_count);
    let single_span_trace_share = share(single_span_trace_count, trace_count);
    let (log_count, logs_linked_share) = match log_counts {
        Some((lc, linked)) => (lc, share(linked, lc)),
        None => (0, None),
    };
    let hints = trace_health_hints(
        orphan_span_share,
        single_span_trace_share,
        logs_linked_share,
    );

    Ok((
        StatusCode::OK,
        Json(json!({
            "startTime": start.to_rfc3339_opts(SecondsFormat::Millis, true),
            "endTime": end.to_rfc3339_opts(SecondsFormat::Millis, true),
            "samplePercent": sample_percent,
            "spanCount": span_count,
            "traceCount": trace_count,
            "orphanSpanShare": orphan_span_share,
            "singleSpanTraceShare": single_span_trace_share,
            "logCount": log_count,
            "logsLinkedShare": logs_linked_share,
            "hints": hints,
        })),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_health_sampling_and_hints_match_node_thresholds() {
        assert_eq!(pick_trace_health_sample_percent(0), 100);
        assert_eq!(pick_trace_health_sample_percent(20_000), 100);
        assert_eq!(pick_trace_health_sample_percent(40_000), 50);
        assert_eq!(pick_trace_health_sample_percent(10_000_000), 1);

        assert_eq!(
            trace_health_hints(Some(0.05), Some(0.30), Some(0.50)),
            Vec::<&str>::new()
        );
        assert_eq!(
            trace_health_hints(Some(0.051), Some(0.31), Some(0.49)),
            vec!["MissingParentSpans", "OneSpanTraces", "UnlinkedLogs"]
        );
        assert_eq!(trace_health_hints(None, None, None), Vec::<&str>::new());
    }
}
