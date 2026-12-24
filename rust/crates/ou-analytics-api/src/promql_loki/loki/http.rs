//! Loki HTTP API v1 Axum handlers (`LokiAPI.ts`, `LokiHttpApi.ts`):
//! - `/loki/loki/api/v1/query` (instant log queries AND instant metric queries)
//! - `/loki/loki/api/v1/query_range` (range log queries AND range metric queries)
//! - `/loki/loki/api/v1/labels` & `/label` (sanitized OTel labels + `since` + `query`)
//! - `/loki/loki/api/v1/label/{labelName}/values` (sanitized OTel + `DETECTED_LEVEL_SQL`)
//! - `/loki/loki/api/v1/series` (`MultiParams` repeated `match[]` + sanitized sets)
//! - `/loki/loki/api/v1/status/buildinfo`

use super::super::*;
use super::eval::{build_rich_logql_where_sql, eval_logql_metric};
use super::labels::{
    append_logql_matcher_sql, label_name_of_attribute, label_of_key_sql, logql_labels_of,
    matches_all_labels, row_severity_number, DETECTED_LEVEL_SQL, LOGQL_DETECTED_LEVEL_LABEL,
};
use super::parser::{parse_logql_ast, LogQLAst, RichLogSelector};
use super::pipeline::{room_for_lines, run_rich_pipeline, too_much_of_lines};

const ONE_HOUR_NS: i128 = 3_600_000_000_000;
const LOKI_MAX_SCANNED_LINES: usize = 20_000;

pub(in crate::promql_loki) fn loki_text_error(status: StatusCode, msg: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("{msg}\n"),
    )
        .into_response()
}

fn loki_eval_error_response(err: PromEvalError) -> Response {
    match err {
        PromEvalError::BadData(m) | PromEvalError::Execution(m) => {
            loki_text_error(StatusCode::BAD_REQUEST, &m)
        }
        PromEvalError::Timeout(_) => {
            loki_text_error(StatusCode::GATEWAY_TIMEOUT, "Request timed out")
        }
        PromEvalError::Internal(detail) => unexplained_failure(&detail, None),
    }
}

async fn authorize_loki_caller(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
) -> Result<(String, TelemetryServiceFilter), Response> {
    authorize_counted_read(state, headers, CompatibleQueryApi::Loki).await
}

fn parse_loki_time_ns(raw: Option<&String>, default_ns: i128) -> Result<i128, String> {
    let Some(s) = raw.map(|v| v.trim()).filter(|v| !v.is_empty()) else {
        return Ok(default_ns);
    };
    if let Ok(int_val) = s.parse::<i128>() {
        if int_val < 0 {
            return Err(format!("could not parse Loki timestamp {s:?}"));
        }
        let ns = if s.len() <= 10 {
            int_val
                .checked_mul(1_000_000_000)
                .ok_or_else(|| format!("could not parse Loki timestamp {s:?}"))?
        } else {
            int_val
        };
        if !(MIN_VALID_TIMESTAMP_NS..=MAX_VALID_TIMESTAMP_NS).contains(&ns) {
            return Err(format!("could not parse Loki timestamp {s:?}"));
        }
        return Ok(ns);
    }
    if let Ok(secs) = s.parse::<f64>() {
        let ns_f = secs * 1_000_000_000.0;
        if !ns_f.is_finite()
            || ns_f < MIN_VALID_TIMESTAMP_NS as f64
            || ns_f > MAX_VALID_TIMESTAMP_NS as f64
        {
            return Err(format!("could not parse Loki timestamp {s:?}"));
        }
        let ns = ns_f.round() as i128;
        if !(MIN_VALID_TIMESTAMP_NS..=MAX_VALID_TIMESTAMP_NS).contains(&ns) {
            return Err(format!("could not parse Loki timestamp {s:?}"));
        }
        return Ok(ns);
    }
    let dt = parse_datetime_str(s).map_err(|_| format!("could not parse Loki timestamp {s:?}"))?;
    let ns = i128::from(dt.timestamp()) * 1_000_000_000 + i128::from(dt.timestamp_subsec_nanos());
    if !(MIN_VALID_TIMESTAMP_NS..=MAX_VALID_TIMESTAMP_NS).contains(&ns) {
        return Err(format!("could not parse Loki timestamp {s:?}"));
    }
    Ok(ns)
}

fn parse_since_ns(raw: Option<&String>) -> Result<Option<i128>, String> {
    let Some(s) = raw.map(|v| v.trim()).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let ms = parse_duration_ms(s)?;
    if ms <= 0 {
        return Err("since duration must be positive".to_string());
    }
    Ok(Some(i128::from(ms) * 1_000_000))
}

fn parse_loki_bounds(params: &MultiParams, now_ns: i128) -> Result<(i128, i128), String> {
    let end_ns = parse_loki_time_ns(params.get("end"), now_ns)?;
    let default_start = match parse_since_ns(params.get("since"))? {
        Some(since_ns) => end_ns.saturating_sub(since_ns).max(0),
        None => end_ns.saturating_sub(ONE_HOUR_NS).max(0),
    };
    let start_ns = parse_loki_time_ns(params.get("start"), default_start)?;
    if end_ns < start_ns {
        return Err("end timestamp must not be before start timestamp".to_string());
    }
    Ok((start_ns, end_ns))
}

fn ns_to_utc(ns: i128) -> DateTime<Utc> {
    let secs = (ns / 1_000_000_000) as i64;
    let nanos = (ns % 1_000_000_000).unsigned_abs() as u32;
    Utc.timestamp_opt(secs, nanos)
        .single()
        .unwrap_or_else(Utc::now)
}

struct LokiStreamQuery<'a> {
    state: &'a AnalyticsApiState,
    project_id: &'a str,
    filter: &'a TelemetryServiceFilter,
    selector: &'a RichLogSelector,
    start_ns: i128,
    end_ns: i128,
    limit: usize,
    forward: bool,
}

async fn run_loki_log_streams(req: &LokiStreamQuery<'_>) -> Response {
    let LokiStreamQuery {
        state,
        project_id,
        filter,
        selector,
        start_ns,
        end_ns,
        limit,
        forward,
    } = *req;
    let start = ns_to_utc(start_ns);
    let end = ns_to_utc(end_ns);
    let order = if forward { "ASC" } else { "DESC" };
    let scan_limit = if selector.filters_past_source() {
        limit.max(LOKI_MAX_SCANNED_LINES)
    } else {
        limit
    };

    let mut stmt = Statement::from_sql(
        "SELECT time, timeUnixNano, severityText, severityNumber, body, attributes FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3");
    build_rich_logql_where_sql(&mut stmt, project_id, filter, selector, start, end);
    stmt.push_sql(&format!(" ORDER BY time {order} LIMIT {scan_limit}"));

    let rows = match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
    {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return loki_text_error(StatusCode::GATEWAY_TIMEOUT, "Request timed out");
        }
        Err(e) => return unexplained_failure(&e, None),
    };

    let room = room_for_lines();
    let mut streams: LogStreamMap = BTreeMap::new();
    let mut kept = 0usize;
    for row in &rows {
        if kept >= limit {
            break;
        }
        let stream_labels = logql_labels_of(
            row.get("attributes").and_then(Value::as_object),
            row_severity_number(row),
            row.get("severityText").and_then(Value::as_str),
        );
        if !matches_all_labels(&stream_labels, &selector.matchers) {
            continue;
        }
        let ts_ns = row
            .get("timeUnixNano")
            .and_then(|v| {
                v.as_str()
                    .map(ToString::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_else(|| end_ns.to_string());
        let body = row
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let (final_body, final_labels) =
            match run_rich_pipeline(&selector.stages, body, stream_labels, &room) {
                Ok(Some(line)) => line,
                Ok(None) => continue,
                Err(too_long) => {
                    return loki_text_error(StatusCode::BAD_REQUEST, &too_much_of_lines(too_long));
                }
            };
        let sig = labels_signature(&final_labels);
        streams
            .entry(sig)
            .or_insert_with(|| (final_labels, Vec::new()))
            .1
            .push([ts_ns, final_body]);
        kept += 1;
    }

    let result: Vec<Value> = streams
        .into_values()
        .map(|(labels, values)| json!({ "stream": labels, "values": values }))
        .collect();
    (
        StatusCode::OK,
        Json(json!({ "status": "success", "data": { "resultType": "streams", "result": result } })),
    )
        .into_response()
}

pub(in crate::promql_loki) async fn loki_query(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return loki_text_error(StatusCode::BAD_REQUEST, "query parameter is required");
    };
    let parsed = match parse_logql_ast(query_str) {
        Ok(q) => q,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let now_ms = Utc::now().timestamp_millis();
    let now_ns = i128::from(now_ms) * 1_000_000;
    let eval_ns = match parse_loki_time_ns(params.get("time"), now_ns) {
        Ok(t) => t,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };

    match parsed {
        LogQLAst::Logs(selector) => {
            let since_ns = match parse_since_ns(params.get("since")) {
                Ok(Some(ns)) => ns,
                Ok(None) => ONE_HOUR_NS,
                Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
            };
            let start_ns = eval_ns.saturating_sub(since_ns).max(0);
            let limit = params
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(LOKI_DEFAULT_LIMIT)
                .clamp(1, LOKI_MAX_LIMIT);
            let forward = params
                .get("direction")
                .is_some_and(|d| d.eq_ignore_ascii_case("forward"));
            run_loki_log_streams(&LokiStreamQuery {
                state: &state,
                project_id: &project_id,
                filter: &filter,
                selector: &selector,
                start_ns,
                end_ns: eval_ns,
                limit,
                forward,
            })
            .await
        }
        LogQLAst::Metric(metric_ast) => {
            let eval_ms = (eval_ns / 1_000_000) as i64;
            let slot = compatible_answer_slot(&CompatibleAnswerKey {
                api: CompatibleAnswerApi::Loki,
                route: CompatibleAnswerRoute::Query,
                project_id: &project_id,
                service_filter: &filter,
                start_ms: eval_ms,
                end_ms: eval_ms,
                now_ms,
                exact_window: Some(json!({ "timeNs": eval_ns.to_string() })),
                parameters: json!({ "query": query_str }),
            });
            if let Some(cached) = get_cached_answer(&state.cache, &slot).await {
                return (StatusCode::OK, Json(cached)).into_response();
            }

            let val = match eval_logql_metric(
                &state,
                &project_id,
                &filter,
                &metric_ast,
                &[eval_ms],
                None,
            )
            .await
            {
                Ok(v) => v,
                Err(e) => return loki_eval_error_response(e),
            };
            let data = match format_eval_value_instant(val, eval_ms) {
                Ok(d) => d,
                Err(e) => return loki_eval_error_response(e),
            };
            let envelope = json!({ "status": "success", "data": data });
            set_cached_answer(&state.cache, &slot, &envelope).await;
            (StatusCode::OK, Json(envelope)).into_response()
        }
    }
}

pub(in crate::promql_loki) async fn loki_query_range(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return loki_text_error(StatusCode::BAD_REQUEST, "query parameter is required");
    };
    let parsed = match parse_logql_ast(query_str) {
        Ok(q) => q,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };

    let now_ms = Utc::now().timestamp_millis();
    let now_ns = i128::from(now_ms) * 1_000_000;
    let (start_ns, end_ns) = match parse_loki_bounds(&params, now_ns) {
        Ok(b) => b,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };

    match parsed {
        LogQLAst::Logs(selector) => {
            let limit = params
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(LOKI_DEFAULT_LIMIT)
                .clamp(1, LOKI_MAX_LIMIT);
            let forward = params
                .get("direction")
                .is_some_and(|d| d.eq_ignore_ascii_case("forward"));
            run_loki_log_streams(&LokiStreamQuery {
                state: &state,
                project_id: &project_id,
                filter: &filter,
                selector: &selector,
                start_ns,
                end_ns,
                limit,
                forward,
            })
            .await
        }
        LogQLAst::Metric(metric_ast) => {
            let start_ms = (start_ns / 1_000_000) as i64;
            let end_ms = (end_ns / 1_000_000) as i64;
            let default_step_ms = metric_ast
                .ranges
                .first()
                .map(|r| r.range_ms)
                .unwrap_or(60_000)
                .max(1_000);
            let step_ms = match params.get("step").map(|s| parse_duration_ms(s)).transpose() {
                Ok(Some(ms)) if ms > 0 => ms,
                Ok(None) => default_step_ms,
                _ => return loki_text_error(StatusCode::BAD_REQUEST, "invalid step parameter"),
            };
            let timestamps = match build_prom_range_timestamps(start_ms, end_ms, step_ms) {
                Ok(ts) => ts,
                Err(msg) => return loki_text_error(StatusCode::BAD_REQUEST, msg),
            };

            let slot = compatible_answer_slot(&CompatibleAnswerKey {
                api: CompatibleAnswerApi::Loki,
                route: CompatibleAnswerRoute::QueryRange,
                project_id: &project_id,
                service_filter: &filter,
                start_ms,
                end_ms,
                now_ms,
                exact_window: Some(json!({
                    "startNs": start_ns.to_string(),
                    "endNs": end_ns.to_string(),
                })),
                parameters: json!({ "query": query_str, "stepMs": step_ms }),
            });
            if let Some(cached) = get_cached_answer(&state.cache, &slot).await {
                return (StatusCode::OK, Json(cached)).into_response();
            }

            let val = match eval_logql_metric(
                &state,
                &project_id,
                &filter,
                &metric_ast,
                &timestamps,
                Some(step_ms),
            )
            .await
            {
                Ok(v) => v,
                Err(e) => return loki_eval_error_response(e),
            };
            let data = match format_eval_value_range(val) {
                Ok(d) => d,
                Err(e) => return loki_eval_error_response(e),
            };
            let envelope = json!({ "status": "success", "data": data });
            set_cached_answer(&state.cache, &slot, &envelope).await;
            (StatusCode::OK, Json(envelope)).into_response()
        }
    }
}

fn parse_optional_log_selector(raw: Option<&String>) -> Result<Option<RichLogSelector>, String> {
    let Some(text) = raw.map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match parse_logql_ast(text)? {
        LogQLAst::Logs(sel) => Ok(Some(sel)),
        LogQLAst::Metric(_) => Err("selector must be a valid LogQL stream selector".to_string()),
    }
}

pub(in crate::promql_loki) async fn loki_labels(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let (start_ns, end_ns) = match parse_loki_bounds(&params, now_ns) {
        Ok(b) => b,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let selector = match parse_optional_log_selector(params.get("query")) {
        Ok(s) => s,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let end = ns_to_utc(end_ns);
    let start = ns_to_utc(start_ns);

    let mut stmt = Statement::from_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS label FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3");
    if let Some(ref sel) = selector {
        build_rich_logql_where_sql(&mut stmt, &project_id, &filter, sel, start, end);
    } else {
        stmt.push_sql(" WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id);
        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
        stmt.push_sql(" AND retentionDate >= now()");
        filter.append_to_statement(&mut stmt, "primaryEntityId");
    }
    stmt.push_sql(" ORDER BY label ASC LIMIT 10000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut names: BTreeSet<String> = BTreeSet::new();
            names.insert(LOGQL_DETECTED_LEVEL_LABEL.to_string());
            for r in rows {
                if let Some(s) = r.get("label").and_then(Value::as_str) {
                    let sanitized = label_name_of_attribute(s);
                    if !sanitized.is_empty() {
                        names.insert(sanitized);
                    }
                }
            }
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": names.into_iter().collect::<Vec<_>>() })),
            )
                .into_response()
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

pub(in crate::promql_loki) async fn loki_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label_name): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &Bytes::new());
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let (start_ns, end_ns) = match parse_loki_bounds(&params, now_ns) {
        Ok(b) => b,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let selector = match parse_optional_log_selector(params.get("query")) {
        Ok(s) => s,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let end = ns_to_utc(end_ns);
    let start = ns_to_utc(start_ns);

    let sanitized_label = label_name_of_attribute(&label_name);
    let mut stmt = Statement::new();
    if sanitized_label == LOGQL_DETECTED_LEVEL_LABEL {
        stmt.push_sql(&format!(
            "SELECT DISTINCT {DETECTED_LEVEL_SQL} AS val FROM "
        ));
    } else {
        let key_sql = label_of_key_sql("k");
        stmt.push_sql(&format!(
            "SELECT DISTINCT arrayJoin(arrayFilter((v, k) -> {key_sql} = "
        ));
        stmt.push_text_param(&sanitized_label, ParamOptions::plain());
        stmt.push_sql(", mapValues(attributes), mapKeys(attributes))) AS val FROM ");
    }
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3");
    if let Some(ref sel) = selector {
        build_rich_logql_where_sql(&mut stmt, &project_id, &filter, sel, start, end);
    } else {
        stmt.push_sql(" WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id);
        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
        stmt.push_sql(" AND retentionDate >= now()");
        filter.append_to_statement(&mut stmt, "primaryEntityId");
    }
    stmt.push_sql(" ORDER BY val ASC LIMIT 10000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut vals: BTreeSet<String> = BTreeSet::new();
            for r in rows {
                if let Some(v) = r
                    .get("val")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    vals.insert(v.to_string());
                }
            }
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": vals.into_iter().collect::<Vec<_>>() })),
            )
                .into_response()
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

pub(in crate::promql_loki) async fn loki_series(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    let (project_id, filter) = match authorize_loki_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now_ns = i128::from(Utc::now().timestamp_millis()) * 1_000_000;
    let (start_ns, end_ns) = match parse_loki_bounds(&params, now_ns) {
        Ok(b) => b,
        Err(e) => return loki_text_error(StatusCode::BAD_REQUEST, &e),
    };
    let end = ns_to_utc(end_ns);
    let start = ns_to_utc(start_ns);

    // Deduplicate all repeated `match[]` selectors across query string and body.
    let mut unique_matches: Vec<String> = Vec::new();
    for raw in params.match_raw() {
        if !unique_matches.contains(raw) {
            unique_matches.push(raw.clone());
        }
    }
    let mut selectors: Vec<RichLogSelector> = Vec::with_capacity(unique_matches.len());
    for raw in &unique_matches {
        match parse_logql_ast(raw) {
            Ok(LogQLAst::Logs(sel)) => selectors.push(sel),
            _ => {
                return loki_text_error(
                    StatusCode::BAD_REQUEST,
                    "match[] must be a valid LogQL stream selector",
                );
            }
        }
    }

    let mut stmt =
        Statement::from_sql("SELECT DISTINCT severityText, severityNumber, attributes FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    stmt.push_sql(" AND retentionDate >= now()");
    filter.append_to_statement(&mut stmt, "primaryEntityId");

    if !selectors.is_empty() {
        stmt.push_sql(" AND (");
        for (idx, sel) in selectors.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.push_sql("(1 = 1");
            for m in &sel.matchers {
                append_logql_matcher_sql(&mut stmt, m);
            }
            stmt.push_sql(")");
        }
        stmt.push_sql(")");
    }
    stmt.push_sql(" LIMIT 1000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut seen = BTreeSet::new();
            let mut sets = Vec::new();
            for row in rows {
                let map = logql_labels_of(
                    row.get("attributes").and_then(Value::as_object),
                    row_severity_number(&row),
                    row.get("severityText").and_then(Value::as_str),
                );
                if !selectors.is_empty()
                    && !selectors
                        .iter()
                        .any(|sel| matches_all_labels(&map, &sel.matchers))
                {
                    continue;
                }
                let sig = labels_signature(&map);
                if seen.insert(sig) {
                    sets.push(map);
                }
            }
            (
                StatusCode::OK,
                Json(json!({ "status": "success", "data": sets })),
            )
                .into_response()
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

pub(in crate::promql_loki) async fn loki_buildinfo(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_loki_caller(&state, &headers).await {
        return resp;
    }
    (
        StatusCode::OK,
        Json(json!({
            "version": "3.0.0",
            "revision": "oneuptime",
            "branch": "",
            "buildUser": "",
            "buildDate": "",
            "goVersion": "",
        })),
    )
        .into_response()
}
