//! Loki HTTP API v1 Axum handlers (`LokiAPI.ts`, `LokiHttpApi.ts`):
//! - `/loki/loki/api/v1/query` (instant log queries AND instant metric queries)
//! - `/loki/loki/api/v1/query_range` (range log queries AND range metric queries)
//! - `/loki/loki/api/v1/status/buildinfo`

use super::super::*;
use super::eval::eval_logql_metric;
use super::labels::{logql_labels_of, matches_all_labels, row_severity_number};
use super::parser::{parse_logql_ast, LogQLAst, RichLogSelector};
use super::pipeline::{room_for_lines, run_rich_pipeline, series_of, too_much_of_lines};
use super::source::{LogRange, LogSource, LOG_COLUMNS};

const ONE_HOUR_NS: i128 = 3_600_000_000_000;
const LOKI_MAX_SCANNED_LINES: usize = 20_000;

/// What Loki answers a query that takes too long.
const LOKI_TIMED_OUT: &str = "Request timed out, decrease the duration of the request or add more label matchers (prefer exact match over regex match) to reduce the amount of data processed.";

pub(in crate::promql_loki) fn loki_text_error(status: StatusCode, msg: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("{msg}\n"),
    )
        .into_response()
}

pub(super) fn loki_eval_error_response(err: PromEvalError) -> Response {
    match err {
        PromEvalError::BadData(m) | PromEvalError::Execution(m) => {
            loki_text_error(StatusCode::BAD_REQUEST, &m)
        }
        PromEvalError::Timeout(_) => loki_text_error(StatusCode::GATEWAY_TIMEOUT, LOKI_TIMED_OUT),
        PromEvalError::Storage(refusal) => refusal.into_response(),
        PromEvalError::Internal(detail) => unexplained_failure(&detail, None),
    }
}

pub(super) async fn authorize_loki_caller(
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

pub(super) fn parse_loki_bounds(
    params: &MultiParams,
    now_ns: i128,
) -> Result<(i128, i128), String> {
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

/// The step of a query that names none: a 250th of its range in whole seconds, one at least, as
/// Loki's.
fn default_step_ms(start_ns: i128, end_ns: i128) -> i64 {
    let seconds = (end_ns - start_ns) / 1_000_000_000 / 250;
    i64::try_from(seconds).unwrap_or(i64::MAX / 1_000).max(1) * 1_000
}

struct LokiStreamQuery<'a> {
    source: LogSource<'a>,
    selector: &'a RichLogSelector,
    start_ns: i128,
    end_ns: i128,
    limit: usize,
    forward: bool,
}

async fn run_loki_log_streams(req: &LokiStreamQuery<'_>) -> Result<Response, PromEvalError> {
    let LokiStreamQuery {
        source,
        selector,
        start_ns,
        end_ns,
        limit,
        forward,
    } = *req;
    let order = if forward { "ASC" } else { "DESC" };
    let scan_limit = if selector.filters_past_source() {
        limit.max(LOKI_MAX_SCANNED_LINES)
    } else {
        limit
    };

    let mut stmt = Statement::from_sql(format!("SELECT {LOG_COLUMNS} FROM "));
    source.append_logs(&mut stmt, selector, LogRange::Lines(start_ns, end_ns));
    stmt.push_sql(&format!(
        " ORDER BY time {order}, timeUnixNano {order} LIMIT {scan_limit}"
    ));
    let mut rows = source.rows(&stmt).await?;

    let room = room_for_lines();
    let mut streams: LogStreamMap = BTreeMap::new();
    let mut kept = 0usize;
    while kept < limit {
        let Some(row) = rows.next().await? else {
            break;
        };
        let stream_labels = logql_labels_of(
            row.get("attributes").and_then(Value::as_object),
            row_severity_number(&row),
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
        let made = run_rich_pipeline(&selector.stages, body, stream_labels, &room);
        let Some((final_body, final_labels)) = made.map_err(too_much_of_lines)? else {
            continue;
        };
        series_of(&mut streams, final_labels, &room)
            .map_err(too_much_of_lines)?
            .push([ts_ns, final_body]);
        kept += 1;
    }

    let result: Vec<Value> = streams
        .into_values()
        .map(|(labels, values)| json!({ "stream": labels, "values": values }))
        .collect();
    let data = json!({ "resultType": "streams", "result": result });
    Ok(Json(json!({ "status": "success", "data": data })).into_response())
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
    let source = LogSource {
        state: &state,
        project_id: &project_id,
        service_filter: &filter,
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
                source,
                selector: &selector,
                start_ns,
                end_ns: eval_ns,
                limit,
                forward,
            })
            .await
            .unwrap_or_else(loki_eval_error_response)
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

            let val = match eval_logql_metric(source, &metric_ast, &[eval_ms]).await {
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
    let source = LogSource {
        state: &state,
        project_id: &project_id,
        service_filter: &filter,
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
                source,
                selector: &selector,
                start_ns,
                end_ns,
                limit,
                forward,
            })
            .await
            .unwrap_or_else(loki_eval_error_response)
        }
        LogQLAst::Metric(metric_ast) => {
            let start_ms = (start_ns / 1_000_000) as i64;
            let end_ms = (end_ns / 1_000_000) as i64;
            let step_ms = match params.get("step").map(|s| parse_duration_ms(s)).transpose() {
                Ok(Some(ms)) if ms > 0 => ms,
                Ok(None) => default_step_ms(start_ns, end_ns),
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

            let val = match eval_logql_metric(source, &metric_ast, &timestamps).await {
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
