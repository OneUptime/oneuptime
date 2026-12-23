//! Prometheus HTTP API v1 Axum handlers and router.

use super::*;
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;

// ============================================================================
// 3. Prometheus HTTP API v1 Handlers
// ============================================================================

pub(super) fn prom_success(data: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({ "status": "success", "data": data })),
    )
        .into_response()
}

pub(super) fn prom_error(status: StatusCode, error_type: &str, msg: &str) -> Response {
    (
        status,
        Json(json!({ "status": "error", "errorType": error_type, "error": msg })),
    )
        .into_response()
}

/// Earliest accepted Unix timestamp in milliseconds (1970-01-01T00:00:00.000Z).
pub(super) const MIN_VALID_TIMESTAMP_MS: i64 = 0;
/// Latest accepted Unix timestamp in milliseconds (9999-12-31T23:59:59.999Z).
pub(super) const MAX_VALID_TIMESTAMP_MS: i64 = 253_402_300_799_999;
/// Earliest accepted Unix timestamp in nanoseconds (1970-01-01T00:00:00Z).
pub(super) const MIN_VALID_TIMESTAMP_NS: i128 = 0;
/// Latest accepted Unix timestamp in nanoseconds (9999-12-31T23:59:59.999999999Z).
pub(super) const MAX_VALID_TIMESTAMP_NS: i128 = 253_402_300_799_999_999_999;

pub(super) fn parse_prom_time_ms(raw: Option<&String>, default_ms: i64) -> Result<i64, String> {
    let Some(s) = raw.map(|v| v.trim()).filter(|v| !v.is_empty()) else {
        return Ok(default_ms);
    };
    if let Ok(secs) = s.parse::<f64>() {
        let ms_f = secs * 1000.0;
        if !ms_f.is_finite()
            || ms_f < MIN_VALID_TIMESTAMP_MS as f64
            || ms_f > MAX_VALID_TIMESTAMP_MS as f64
        {
            return Err(format!("invalid timestamp {s:?}"));
        }
        let ms = ms_f.round() as i64;
        if !(MIN_VALID_TIMESTAMP_MS..=MAX_VALID_TIMESTAMP_MS).contains(&ms) {
            return Err(format!("invalid timestamp {s:?}"));
        }
        return Ok(ms);
    }
    let dt = parse_datetime_str(s).map_err(|_| format!("invalid timestamp {s:?}"))?;
    let ms = dt.timestamp_millis();
    if !(MIN_VALID_TIMESTAMP_MS..=MAX_VALID_TIMESTAMP_MS).contains(&ms) {
        return Err(format!("invalid timestamp {s:?}"));
    }
    Ok(ms)
}

/// Builds the evaluation timestamp grid for Prometheus `query_range` using
/// overflow-proof `i128` step counting and `checked_add` progression so extreme
/// timestamps can never infinite-loop or trigger `Vec::with_capacity` aborts.
pub(super) fn build_prom_range_timestamps(
    start_ms: i64,
    end_ms: i64,
    step_ms: i64,
) -> Result<Vec<i64>, &'static str> {
    if end_ms < start_ms {
        return Err("end timestamp must not be before start timestamp");
    }
    if step_ms <= 0 {
        return Err("invalid step parameter");
    }
    let span_ms = i128::from(end_ms) - i128::from(start_ms);
    let step_count = (span_ms / i128::from(step_ms)) + 1;
    if step_count > PROMQL_MAX_RANGE_STEPS as i128 {
        return Err(
            "exceeded maximum resolution of 11,000 points per timeseries. Try decreasing the query resolution (?step=XX)",
        );
    }
    let cap = usize::try_from(step_count).unwrap_or(PROMQL_MAX_RANGE_STEPS);
    let mut timestamps = Vec::with_capacity(cap);
    let mut cur = start_ms;
    while cur <= end_ms {
        timestamps.push(cur);
        let Some(next) = cur.checked_add(step_ms) else {
            break;
        };
        cur = next;
    }
    Ok(timestamps)
}

/// What Node's Prometheus and Loki handlers tell a master admin whose request
/// names no project.
pub(super) const NO_PROJECT: &str = "This request names no project. Use a project API key, or send the project's ID in the ProjectID header.";

/// The project a Prometheus or Loki read names, and the services the caller
/// may read in it. A caller is refused as Node's route guard and handler
/// refuse it, in OneUptime's error envelope (`{"message": ...}`), not the
/// API's: Node passes those refusals on to its error handler.
pub(super) async fn authorize_compatible_read(
    headers: &RequestCaller,
    table: &str,
) -> Result<(String, TelemetryServiceFilter), Response> {
    let (project_id, scope) = authorize_guarded_read(headers, None, table, NO_PROJECT)
        .await
        .map_err(IntoResponse::into_response)?;
    Ok((project_id, scope.to_service_filter(None, None)))
}

/// [`authorize_compatible_read`], then the project's rate: each request to the API is a query
/// too, counted for the project it reads (`CompatibleQueryRateLimit.getMiddleware`, registered
/// after the user middleware and before the handler, so a flood is refused before it reads a
/// row).
pub(super) async fn authorize_counted_read(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    api: CompatibleQueryApi,
) -> Result<(String, TelemetryServiceFilter), Response> {
    let table = match api {
        CompatibleQueryApi::Prometheus => "MetricItemV3",
        CompatibleQueryApi::Loki => "LogItemV3",
    };
    let (project_id, filter) = authorize_compatible_read(headers, table).await?;
    if let Some(limit) = state.compatible_query_limit() {
        limit
            .consume(api, &project_id)
            .await
            .map_err(|refusal| compatible_query_refusal(api, &refusal))?;
    }
    Ok((project_id, filter))
}

/// A project over its rate: 429 with `Retry-After`, in the API's own shape - Prometheus' error
/// envelope, unavailable for now, or Loki's plain text (`refuseTooMany`).
pub(super) fn compatible_query_refusal(
    api: CompatibleQueryApi,
    refusal: &CompatibleQueryRefusal,
) -> Response {
    let mut response = match api {
        CompatibleQueryApi::Prometheus => prom_error(
            StatusCode::TOO_MANY_REQUESTS,
            "unavailable",
            COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
        ),
        CompatibleQueryApi::Loki => loki_text_error(
            StatusCode::TOO_MANY_REQUESTS,
            COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
        ),
    };
    response.headers_mut().insert(
        header::RETRY_AFTER,
        axum::http::HeaderValue::from(refusal.retry_after_seconds.max(1)),
    );
    response
}

pub(super) async fn authorize_prom_caller(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
) -> Result<(String, TelemetryServiceFilter), Response> {
    authorize_counted_read(state, headers, CompatibleQueryApi::Prometheus).await
}

pub(super) fn format_prom_value(v: f64) -> String {
    if v.is_nan() {
        "NaN".to_string()
    } else if v.is_infinite() {
        if v.is_sign_positive() {
            "+Inf".to_string()
        } else {
            "-Inf".to_string()
        }
    } else {
        v.to_string()
    }
}

pub(super) fn decode_form_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (
                    (bytes[i + 1] as char).to_digit(16),
                    (bytes[i + 2] as char).to_digit(16),
                ) {
                    out.push(((hi << 4) | lo) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A request's parameters: the query string's, then the body's, a JSON object
/// or a form, over them, as Node's `readParams` spreads the body over the
/// query. Within the body the first of a repeated name is kept.
/// Multi-valued request parameters preserving repeated keys such as `match[]`
/// across both the raw URL query string and form/JSON request bodies.
#[derive(Debug, Default)]
pub(super) struct MultiParams {
    single: BTreeMap<String, String>,
    matches: Vec<String>,
}

impl MultiParams {
    pub(super) fn from_raw_query_and_body(raw_query: Option<&str>, body: &Bytes) -> Self {
        let mut out = Self::default();
        if let Some(q) = raw_query {
            for pair in q.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
                let k = decode_form_component(raw_k);
                let v = decode_form_component(raw_v);
                if k == "match[]" || k == "match" {
                    let trimmed = v.trim();
                    if !trimmed.is_empty() {
                        out.matches.push(trimmed.to_string());
                    }
                }
                out.single.entry(k).or_insert(v);
            }
        }
        if !body.is_empty() {
            let text = String::from_utf8_lossy(body);
            let trimmed = text.trim();
            if trimmed.starts_with('{') {
                if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
                    for (k, v) in map {
                        if k == "match[]" || k == "match" {
                            match &v {
                                Value::String(s) if !s.trim().is_empty() => {
                                    out.matches.push(s.trim().to_string());
                                }
                                Value::Array(arr) => {
                                    for item in arr {
                                        if let Some(s) =
                                            item.as_str().map(str::trim).filter(|s| !s.is_empty())
                                        {
                                            out.matches.push(s.to_string());
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        let s = match v {
                            Value::String(s) => s,
                            Value::Number(n) => n.to_string(),
                            Value::Bool(b) => b.to_string(),
                            _ => continue,
                        };
                        out.single.insert(k, s);
                    }
                }
            } else {
                let mut body_seen: BTreeSet<String> = BTreeSet::new();
                for pair in trimmed.split('&') {
                    if pair.is_empty() {
                        continue;
                    }
                    let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
                    let k = decode_form_component(raw_k);
                    let v = decode_form_component(raw_v);
                    if k == "match[]" || k == "match" {
                        let t = v.trim();
                        if !t.is_empty() {
                            out.matches.push(t.to_string());
                        }
                    }
                    if body_seen.insert(k.clone()) {
                        out.single.insert(k, v);
                    }
                }
            }
        }
        out
    }

    pub(super) fn get(&self, key: &str) -> Option<&String> {
        self.single.get(key)
    }

    pub(super) fn match_raw(&self) -> &[String] {
        &self.matches
    }

    pub(super) fn match_selectors(&self) -> Result<Vec<VectorSelector>, &'static str> {
        let mut selectors = Vec::with_capacity(self.matches.len());
        for raw in &self.matches {
            match parse_promql(raw) {
                Ok(PromExpr::VectorSelector(sel)) => selectors.push(sel),
                _ => return Err("match[] must be a valid series selector"),
            }
        }
        Ok(selectors)
    }
}

pub(super) fn merge_query_and_body_params(
    mut params: BTreeMap<String, String>,
    body: &Bytes,
) -> BTreeMap<String, String> {
    params.extend(read_body_params(body));
    params
}

pub(super) fn read_body_params(body: &Bytes) -> BTreeMap<String, String> {
    let mut params = BTreeMap::new();
    if body.is_empty() {
        return params;
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            for (k, v) in map {
                let s = match v {
                    Value::String(s) => s,
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => continue,
                };
                params.entry(k).or_insert(s);
            }
        }
        return params;
    }
    for pair in trimmed.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = decode_form_component(raw_k);
        let v = decode_form_component(raw_v);
        params.entry(k).or_insert(v);
    }
    params
}

pub(super) fn prom_eval_error_response(err: PromEvalError) -> Response {
    match err {
        PromEvalError::BadData(m) => prom_error(StatusCode::BAD_REQUEST, "bad_data", &m),
        PromEvalError::Execution(m) => {
            prom_error(StatusCode::UNPROCESSABLE_ENTITY, "execution", &m)
        }
        PromEvalError::Timeout(m) => prom_error(StatusCode::GATEWAY_TIMEOUT, "timeout", &m),
        PromEvalError::Internal(e) => unexplained_failure(&e, None),
    }
}

pub(super) fn format_eval_value_instant(
    val: EvalValue,
    eval_ms: i64,
) -> Result<Value, PromEvalError> {
    match val {
        EvalValue::Scalar(pts) => {
            let pt = pts.first().cloned().unwrap_or(SamplePoint {
                ts_ms: eval_ms,
                value: f64::NAN,
            });
            Ok(json!({
                "resultType": "scalar",
                "result": [pt.ts_ms as f64 / 1000.0, format_prom_value(pt.value)],
            }))
        }
        EvalValue::Vector(series) => {
            let result: Vec<Value> = series
                .into_iter()
                .filter_map(|s| {
                    let pt = s.samples.first()?;
                    Some(json!({
                        "metric": s.labels,
                        "value": [pt.ts_ms as f64 / 1000.0, format_prom_value(pt.value)],
                    }))
                })
                .collect();
            Ok(json!({ "resultType": "vector", "result": result }))
        }
        EvalValue::Matrix(series) => {
            let result: Vec<Value> = series
                .into_iter()
                .map(|s| {
                    let values: Vec<Value> = s
                        .samples
                        .into_iter()
                        .map(|p| json!([p.ts_ms as f64 / 1000.0, format_prom_value(p.value)]))
                        .collect();
                    json!({ "metric": s.labels, "values": values })
                })
                .collect();
            Ok(json!({ "resultType": "matrix", "result": result }))
        }
        EvalValue::String => Err(PromEvalError::BadData(
            "bare string literal cannot be evaluated as a metric query".to_string(),
        )),
    }
}

pub(super) fn format_eval_value_range(val: EvalValue) -> Result<Value, PromEvalError> {
    let series = match val {
        EvalValue::Vector(v) => v,
        EvalValue::Scalar(pts) => {
            if pts.is_empty() {
                Vec::new()
            } else {
                vec![EvalSeries {
                    labels: BTreeMap::new(),
                    samples: pts,
                }]
            }
        }
        EvalValue::Matrix(_) => {
            return Err(PromEvalError::BadData(
                "range vector expressions cannot be evaluated on query_range; wrap them in a range function such as rate() or avg_over_time()".to_string(),
            ));
        }
        EvalValue::String => {
            return Err(PromEvalError::BadData(
                "bare string literal cannot be evaluated as a metric query".to_string(),
            ));
        }
    };
    let result: Vec<Value> = series
        .into_iter()
        .map(|s| {
            let values: Vec<Value> = s
                .samples
                .into_iter()
                .map(|p| json!([p.ts_ms as f64 / 1000.0, format_prom_value(p.value)]))
                .collect();
            json!({ "metric": s.labels, "values": values })
        })
        .collect();
    Ok(json!({ "resultType": "matrix", "result": result }))
}

pub(super) async fn prom_query(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "query parameter is required",
        );
    };
    let now_ms = Utc::now().timestamp_millis();
    let eval_ms = match parse_prom_time_ms(params.get("time"), now_ms) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let expr = match parse_promql_rich(query_str) {
        Ok(e) => e,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };

    let slot = compatible_answer_slot(&CompatibleAnswerKey {
        api: CompatibleAnswerApi::Prometheus,
        route: CompatibleAnswerRoute::Query,
        project_id: &project_id,
        service_filter: &filter,
        start_ms: eval_ms,
        end_ms: eval_ms,
        now_ms,
        exact_window: None,
        parameters: json!({ "query": query_str }),
    });
    if let Some(cached) = get_cached_answer(&state.cache, &slot).await {
        return (StatusCode::OK, Json(cached)).into_response();
    }

    let ctx = EvalContext::clickhouse(&state, &project_id, &filter, eval_ms, eval_ms);
    let val = match eval_rich_prom_expr(&ctx, &expr, &[eval_ms]).await {
        Ok(v) => v,
        Err(err) => return prom_eval_error_response(err),
    };
    let data = match format_eval_value_instant(val, eval_ms) {
        Ok(d) => d,
        Err(err) => return prom_eval_error_response(err),
    };
    let envelope = json!({ "status": "success", "data": data });
    set_cached_answer(&state.cache, &slot, &envelope).await;
    (StatusCode::OK, Json(envelope)).into_response()
}

pub(super) async fn prom_query_range(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(query_str) = params
        .get("query")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "query parameter is required",
        );
    };
    let now_ms = Utc::now().timestamp_millis();
    let start_ms = match parse_prom_time_ms(params.get("start"), now_ms - 3_600_000) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let end_ms = match parse_prom_time_ms(params.get("end"), now_ms) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    if end_ms < start_ms {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "end timestamp must not be before start timestamp",
        );
    }
    let step_ms = match params.get("step").map(|s| parse_duration_ms(s)).transpose() {
        Ok(Some(ms)) if ms > 0 => ms,
        Ok(None) => 60_000,
        _ => {
            return prom_error(
                StatusCode::BAD_REQUEST,
                "bad_data",
                "invalid step parameter",
            )
        }
    };

    let timestamps = match build_prom_range_timestamps(start_ms, end_ms, step_ms) {
        Ok(ts) => ts,
        Err(msg) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", msg),
    };

    let expr = match parse_promql_rich(query_str) {
        Ok(e) => e,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };

    let slot = compatible_answer_slot(&CompatibleAnswerKey {
        api: CompatibleAnswerApi::Prometheus,
        route: CompatibleAnswerRoute::QueryRange,
        project_id: &project_id,
        service_filter: &filter,
        start_ms,
        end_ms,
        now_ms,
        exact_window: None,
        parameters: json!({ "query": query_str, "stepMs": step_ms }),
    });
    if let Some(cached) = get_cached_answer(&state.cache, &slot).await {
        return (StatusCode::OK, Json(cached)).into_response();
    }

    let ctx = EvalContext::clickhouse(&state, &project_id, &filter, start_ms, end_ms);
    let val = match eval_rich_prom_expr(&ctx, &expr, &timestamps).await {
        Ok(v) => v,
        Err(err) => return prom_eval_error_response(err),
    };
    let data = match format_eval_value_range(val) {
        Ok(d) => d,
        Err(err) => return prom_eval_error_response(err),
    };
    let envelope = json!({ "status": "success", "data": data });
    set_cached_answer(&state.cache, &slot, &envelope).await;
    (StatusCode::OK, Json(envelope)).into_response()
}

pub(super) async fn prom_series(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let selectors = match params.match_selectors() {
        Ok(sels) if !sels.is_empty() => sels,
        Ok(_) => {
            return prom_error(
                StatusCode::BAD_REQUEST,
                "bad_data",
                "Send at least one match[] selector, such as match[]=up{job=\"api\"}.",
            );
        }
        Err(msg) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", msg),
    };
    let now_ms = Utc::now().timestamp_millis();
    let start_ms = match parse_prom_time_ms(params.get("start"), now_ms - 3_600_000) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let end_ms = match parse_prom_time_ms(params.get("end"), now_ms) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    if end_ms < start_ms {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "end timestamp must not be before start timestamp",
        );
    }

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut label_sets: Vec<BTreeMap<String, String>> = Vec::new();
    for selector in &selectors {
        match fetch_selector_series(&state, &project_id, &filter, selector, start_ms, end_ms).await
        {
            Ok(series) => {
                for s in series {
                    if seen.insert(labels_signature(&s.labels)) {
                        label_sets.push(s.labels);
                    }
                }
            }
            Err(e) => return unexplained_failure(&e, None),
        }
    }
    prom_success(json!(label_sets))
}

const PROM_STRUCTURAL_LABELS: &[&str] = &["__name__", "instance", "job", "le", "quantile"];

async fn fetch_series_for_match_selectors(
    state: &AnalyticsApiState,
    project_id: &str,
    filter: &TelemetryServiceFilter,
    selectors: &[VectorSelector],
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<EvalSeries>, ClickHouseError> {
    let mut all = Vec::new();
    for sel in selectors {
        let mut series =
            fetch_selector_series(state, project_id, filter, sel, start_ms, end_ms).await?;
        all.append(&mut series);
    }
    Ok(all)
}

fn push_prometheus_series_names_for_metric(
    out: &mut BTreeSet<String>,
    raw_name: &str,
    raw_unit: Option<&str>,
    point_type: Option<&str>,
    is_monotonic: Option<bool>,
) {
    let family = to_prometheus_family_name(raw_name, raw_unit, point_type, is_monotonic);
    if family.is_empty() {
        return;
    }
    match point_type {
        Some("Histogram") => {
            out.insert(format!("{family}_bucket"));
            out.insert(format!("{family}_count"));
            out.insert(format!("{family}_sum"));
        }
        Some("ExponentialHistogram") => {
            out.insert(format!("{family}_count"));
            out.insert(format!("{family}_sum"));
        }
        Some("Summary") => {
            out.insert(family.clone());
            out.insert(format!("{family}_count"));
            out.insert(format!("{family}_sum"));
        }
        _ => {
            out.insert(family);
        }
    }
}

pub(super) async fn prom_labels(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &body);
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let selectors = match params.match_selectors() {
        Ok(sels) => sels,
        Err(msg) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", msg),
    };
    let now_ms = Utc::now().timestamp_millis();
    let start_ms =
        match parse_prom_time_ms(params.get("start"), now_ms - DEFAULT_METADATA_LOOKBACK_MS) {
            Ok(t) => t,
            Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
        };
    let end_ms = match parse_prom_time_ms(params.get("end"), now_ms) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    if end_ms < start_ms {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "end timestamp must not be before start timestamp",
        );
    }
    let limit = params
        .get("limit")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(10_000)
        .min(10_000);

    // When `match[]` selectors are present, derive label names from materialized series so
    // MutableMetricItem and synthesized `le`/`quantile` labels are returned (`PrometheusAPI.ts:411`).
    if !selectors.is_empty() {
        return match fetch_series_for_match_selectors(
            &state,
            &project_id,
            &filter,
            &selectors,
            start_ms,
            end_ms,
        )
        .await
        {
            Ok(series) => {
                let mut labels: BTreeSet<String> = BTreeSet::new();
                for s in series {
                    for k in s.labels.keys() {
                        if !k.is_empty() {
                            labels.insert(k.clone());
                        }
                    }
                }
                let out: Vec<String> = labels.into_iter().take(limit).collect();
                prom_success(json!(out))
            }
            Err(e) => unexplained_failure(&e, None),
        };
    }

    let start_dt = Utc
        .timestamp_millis_opt(start_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let end_dt = Utc
        .timestamp_millis_opt(end_ms)
        .single()
        .unwrap_or_else(Utc::now);

    let mut stmt = Statement::from_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS label FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.clone());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_dt));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_dt));
    stmt.push_sql(" AND retentionDate >= now()");
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY label ASC LIMIT 10000");

    let mut rows = match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => rows,
        Err(e) => return unexplained_failure(&e, None),
    };

    // Union live attribute keys from `MutableMetricItem` (best-effort if table absent in mocks).
    let mut mut_stmt = Statement::from_sql(
        "SELECT DISTINCT arrayJoin(attributeKeys) AS label FROM (\
         SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
           argMax(time, version) AS time, \
           argMax(attributeKeys, version) AS attributeKeys, \
           argMax(retentionDate, version) AS retentionDate, \
           argMax(isDeleted, version) AS isDeleted FROM ",
    );
    mut_stmt.push_identifier(state.client.database());
    mut_stmt.push_sql(".MutableMetricItem WHERE projectId = ");
    mut_stmt.push_param(ChParamType::String, project_id);
    filter.append_to_statement(&mut mut_stmt, "primaryEntityId");
    mut_stmt.push_sql(
        " GROUP BY projectId, name, primaryEntityType, primaryEntityId, metricPointId\
         ) AS mutable_metric_latest WHERE mutable_metric_latest.isDeleted = false \
         AND mutable_metric_latest.time >= ",
    );
    mut_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_dt));
    mut_stmt.push_sql(" AND mutable_metric_latest.time <= ");
    mut_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_dt));
    mut_stmt.push_sql(" AND mutable_metric_latest.retentionDate >= now() ORDER BY label ASC LIMIT 10000");
    if let Ok(mut mut_rows) = state
        .client
        .query_statement_json_values(&mut_stmt, &QuerySettings::suggestion())
        .await
    {
        rows.append(&mut mut_rows);
    }

    let mut labels: BTreeSet<String> = PROM_STRUCTURAL_LABELS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for r in rows {
        if let Some(s) = r.get("label").and_then(Value::as_str) {
            if matches!(
                s,
                "scope.attributes"
                    | "scope.droppedAttributesCount"
                    | "scope.dropped_attributes_count"
            ) {
                continue;
            }
            let norm = to_promql_label_name(s);
            if !norm.is_empty() {
                labels.insert(norm);
            }
        }
    }
    let out: Vec<String> = labels.into_iter().take(limit).collect();
    prom_success(json!(out))
}

fn append_prom_label_value_select_expr(stmt: &mut Statement, label_name: &str) {
    if label_name == "job" {
        stmt.push_sql(
            "SELECT DISTINCT if(attributes['job'] != '', attributes['job'], \
             if(attributes['resource.service.namespace'] != '' AND attributes['resource.service.name'] != '', \
                concat(attributes['resource.service.namespace'], '/', attributes['resource.service.name']), \
                attributes['resource.service.name'])) AS val FROM ",
        );
    } else if label_name == "instance" {
        stmt.push_sql(
            "SELECT DISTINCT if(attributes['instance'] != '', attributes['instance'], \
             if(attributes['resource.service.instance.id'] != '', attributes['resource.service.instance.id'], \
                attributes['resource.host.name'])) AS val FROM ",
        );
    } else {
        stmt.push_sql("SELECT DISTINCT if(attributes[");
        stmt.push_text_param(label_name, ParamOptions::plain());
        stmt.push_sql("] != '', attributes[");
        stmt.push_text_param(label_name, ParamOptions::plain());
        stmt.push_sql(
            "], arrayFirst((v, k) -> v != '' AND replaceRegexpAll(k, '[^a-zA-Z0-9_]', '_') = ",
        );
        stmt.push_text_param(label_name, ParamOptions::plain());
        stmt.push_sql(", mapValues(attributes), mapKeys(attributes))) AS val FROM ");
    }
}

async fn collect_prom_metric_name_values(
    state: &AnalyticsApiState,
    project_id: &str,
    filter: &TelemetryServiceFilter,
    start_dt: DateTime<Utc>,
    end_dt: DateTime<Utc>,
    rows: &[Value],
) -> BTreeSet<String> {
    let mut vals: BTreeSet<String> = BTreeSet::new();
    let pg_catalog = load_pg_metric_type_catalog(state, project_id)
        .await
        .unwrap_or_default();
    let mut pg_by_lower: HashMap<String, &PgMetricTypeCatalogEntry> =
        HashMap::with_capacity(pg_catalog.len() * 2);
    for entry in &pg_catalog {
        pg_by_lower.insert(entry.name.to_ascii_lowercase(), entry);
        pg_by_lower.insert(
            to_promql_metric_name(&entry.name).to_ascii_lowercase(),
            entry,
        );
    }

    let mut seen_raw_lower: BTreeSet<String> = BTreeSet::new();
    for r in rows {
        if let Some(v) = r
            .get("val")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            seen_raw_lower.insert(v.to_ascii_lowercase());
            let pg_entry = pg_by_lower
                .get(&v.to_ascii_lowercase())
                .or_else(|| pg_by_lower.get(&to_promql_metric_name(v).to_ascii_lowercase()))
                .copied();
            let pt = r.get("pt").and_then(Value::as_str).filter(|s| !s.is_empty());
            let mono = pg_entry
                .and_then(|e| e.is_monotonic)
                .or_else(|| r.get("mono").and_then(Value::as_bool));
            let raw_unit = pg_entry
                .map(|e| e.raw_unit.as_str())
                .filter(|u| !u.is_empty());
            push_prometheus_series_names_for_metric(&mut vals, v, raw_unit, pt, mono);
        }
    }

    // Union live metric names from `MutableMetricItem`.
    let mut mut_stmt = Statement::from_sql(
        "SELECT DISTINCT name AS val FROM (\
         SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
           argMax(time, version) AS time, \
           argMax(retentionDate, version) AS retentionDate, \
           argMax(isDeleted, version) AS isDeleted FROM ",
    );
    mut_stmt.push_identifier(state.client.database());
    mut_stmt.push_sql(".MutableMetricItem WHERE projectId = ");
    mut_stmt.push_param(ChParamType::String, project_id.to_string());
    filter.append_to_statement(&mut mut_stmt, "primaryEntityId");
    mut_stmt.push_sql(
        " GROUP BY projectId, name, primaryEntityType, primaryEntityId, metricPointId\
         ) AS mutable_metric_latest WHERE mutable_metric_latest.isDeleted = false \
         AND mutable_metric_latest.time >= ",
    );
    mut_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_dt));
    mut_stmt.push_sql(" AND mutable_metric_latest.time <= ");
    mut_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_dt));
    mut_stmt
        .push_sql(" AND mutable_metric_latest.retentionDate >= now() ORDER BY val ASC LIMIT 10000");
    if let Ok(mut_rows) = state
        .client
        .query_statement_json_values(&mut_stmt, &QuerySettings::suggestion())
        .await
    {
        for r in mut_rows {
            if let Some(v) = r
                .get("val")
                .and_then(Value::as_str)
                .filter(|s| is_mutable_metric_name(s))
            {
                seen_raw_lower.insert(v.to_ascii_lowercase());
                let pg_entry = pg_by_lower.get(&v.to_ascii_lowercase()).copied();
                let raw_unit = pg_entry
                    .map(|e| e.raw_unit.as_str())
                    .filter(|u| !u.is_empty());
                push_prometheus_series_names_for_metric(
                    &mut vals,
                    v,
                    raw_unit,
                    None,
                    pg_entry.and_then(|e| e.is_monotonic),
                );
            }
        }
    }

    // Include PG MetricType catalog entries for unrestricted callers (matching Node `listPromQLMetricNames`).
    let unrestricted_scope = filter.service_ids.is_none()
        && filter
            .excluded_service_ids
            .as_ref()
            .is_none_or(Vec::is_empty);
    if unrestricted_scope {
        for entry in &pg_catalog {
            if seen_raw_lower.contains(&entry.name.to_ascii_lowercase()) {
                continue;
            }
            let raw_unit = (!entry.raw_unit.is_empty()).then_some(entry.raw_unit.as_str());
            push_prometheus_series_names_for_metric(
                &mut vals,
                &entry.name,
                raw_unit,
                None,
                entry.is_monotonic,
            );
        }
    }

    vals
}

async fn collect_mutable_metric_label_values(
    state: &AnalyticsApiState,
    project_id: &str,
    filter: &TelemetryServiceFilter,
    label_name: &str,
    start_dt: DateTime<Utc>,
    end_dt: DateTime<Utc>,
    vals: &mut BTreeSet<String>,
) {
    let mut mut_stmt = Statement::new();
    append_prom_label_value_select_expr(&mut mut_stmt, label_name);
    mut_stmt.push_sql(
        "(SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
           argMax(time, version) AS time, \
           argMax(attributes, version) AS attributes, \
           argMax(retentionDate, version) AS retentionDate, \
           argMax(isDeleted, version) AS isDeleted FROM ",
    );
    mut_stmt.push_identifier(state.client.database());
    mut_stmt.push_sql(".MutableMetricItem WHERE projectId = ");
    mut_stmt.push_param(ChParamType::String, project_id.to_string());
    filter.append_to_statement(&mut mut_stmt, "primaryEntityId");
    mut_stmt.push_sql(
        " GROUP BY projectId, name, primaryEntityType, primaryEntityId, metricPointId\
         ) AS mutable_metric_latest WHERE mutable_metric_latest.isDeleted = false \
         AND mutable_metric_latest.time >= ",
    );
    mut_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_dt));
    mut_stmt.push_sql(" AND mutable_metric_latest.time <= ");
    mut_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_dt));
    mut_stmt
        .push_sql(" AND mutable_metric_latest.retentionDate >= now() ORDER BY val ASC LIMIT 10000");
    if let Ok(mut_rows) = state
        .client
        .query_statement_json_values(&mut_stmt, &QuerySettings::suggestion())
        .await
    {
        for r in mut_rows {
            if let Some(v) = r
                .get("val")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                vals.insert(v.to_string());
            }
        }
    }
}

pub(super) async fn prom_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label_name): Path<String>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let params = MultiParams::from_raw_query_and_body(raw_query.as_deref(), &Bytes::new());
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let selectors = match params.match_selectors() {
        Ok(sels) => sels,
        Err(msg) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", msg),
    };
    let now_ms = Utc::now().timestamp_millis();
    let start_ms =
        match parse_prom_time_ms(params.get("start"), now_ms - DEFAULT_METADATA_LOOKBACK_MS) {
            Ok(t) => t,
            Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
        };
    let end_ms = match parse_prom_time_ms(params.get("end"), now_ms) {
        Ok(t) => t,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    if end_ms < start_ms {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "end timestamp must not be before start timestamp",
        );
    }
    let limit = params
        .get("limit")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(10_000)
        .min(10_000);

    // When `match[]` selectors are present, derive label values from materialized series so
    // MutableMetricItem and synthesized `le`/`quantile` work (`PrometheusAPI.ts:437-442`).
    if !selectors.is_empty() {
        return match fetch_series_for_match_selectors(
            &state,
            &project_id,
            &filter,
            &selectors,
            start_ms,
            end_ms,
        )
        .await
        {
            Ok(series) => {
                let mut vals: BTreeSet<String> = BTreeSet::new();
                for s in series {
                    if let Some(v) = s.labels.get(&label_name).filter(|v| !v.is_empty()) {
                        vals.insert(v.clone());
                    }
                }
                let out: Vec<String> = vals.into_iter().take(limit).collect();
                prom_success(json!(out))
            }
            Err(e) => unexplained_failure(&e, None),
        };
    }

    let start_dt = Utc
        .timestamp_millis_opt(start_ms)
        .single()
        .unwrap_or_else(Utc::now);
    let end_dt = Utc
        .timestamp_millis_opt(end_ms)
        .single()
        .unwrap_or_else(Utc::now);

    let mut stmt = Statement::new();
    if label_name == "__name__" {
        stmt.push_sql(
            "SELECT DISTINCT name AS val, any(metricPointType) AS pt, any(isMonotonic) AS mono FROM ",
        );
    } else {
        append_prom_label_value_select_expr(&mut stmt, &label_name);
    }
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.clone());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_dt));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_dt));
    stmt.push_sql(" AND retentionDate >= now()");
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    if label_name == "__name__" {
        stmt.push_sql(" GROUP BY name ORDER BY val ASC LIMIT 10000");
    } else {
        stmt.push_sql(" ORDER BY val ASC LIMIT 10000");
    }

    let rows = match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => rows,
        Err(e) => return unexplained_failure(&e, None),
    };

    let vals = if label_name == "__name__" {
        collect_prom_metric_name_values(&state, &project_id, &filter, start_dt, end_dt, &rows).await
    } else {
        let mut set: BTreeSet<String> = rows
            .into_iter()
            .filter_map(|r| {
                r.get("val")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .collect();
        collect_mutable_metric_label_values(
            &state,
            &project_id,
            &filter,
            &label_name,
            start_dt,
            end_dt,
            &mut set,
        )
        .await;
        set
    };

    let out: Vec<String> = vals.into_iter().take(limit).collect();
    prom_success(json!(out))
}

pub(super) async fn prom_query_exemplars(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_prom_caller(&state, &headers).await {
        return resp;
    }
    prom_success(json!([]))
}

#[derive(Debug, Clone)]
pub(in crate::promql_loki) struct PgMetricTypeCatalogEntry {
    pub(in crate::promql_loki) name: String,
    pub(in crate::promql_loki) description: String,
    pub(in crate::promql_loki) raw_unit: String,
    pub(in crate::promql_loki) unit: String,
    pub(in crate::promql_loki) is_monotonic: Option<bool>,
}

pub(in crate::promql_loki) async fn load_pg_metric_type_catalog(
    state: &AnalyticsApiState,
    project_id: &str,
) -> Result<Vec<PgMetricTypeCatalogEntry>, sqlx::Error> {
    let (Some(pool), Ok(project_uuid)) = (state.pg_pool(), Uuid::parse_str(project_id)) else {
        return Ok(Vec::new());
    };
    let rows = sqlx::query(
        r#"SELECT "name", "description", "unit", "isMonotonic"
           FROM "MetricType"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC
           LIMIT 10000"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let name: String = row.try_get("name").unwrap_or_default();
        if name.trim().is_empty() {
            continue;
        }
        let description: String = row
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .unwrap_or_default();
        let raw_unit: String = row
            .try_get::<Option<String>, _>("unit")
            .ok()
            .flatten()
            .unwrap_or_default();
        let is_monotonic: Option<bool> =
            row.try_get::<Option<bool>, _>("isMonotonic").ok().flatten();
        out.push(PgMetricTypeCatalogEntry {
            name,
            description,
            unit: to_prometheus_unit(&raw_unit),
            raw_unit,
            is_monotonic,
        });
    }
    Ok(out)
}

pub(in crate::promql_loki) fn to_prometheus_unit(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "1" || (trimmed.starts_with('{') && trimmed.ends_with('}'))
    {
        return String::new();
    }
    let map_part = |part: &str, plural: bool| -> String {
        let p = part.trim();
        if p.is_empty() || p == "1" || (p.starts_with('{') && p.ends_with('}')) {
            return String::new();
        }
        match (p, plural) {
            ("s" | "sec" | "second" | "seconds", true) => "seconds".to_string(),
            ("s" | "sec" | "second" | "seconds", false) => "second".to_string(),
            ("ms", true) => "milliseconds".to_string(),
            ("ms", false) => "millisecond".to_string(),
            ("us" | "µs", true) => "microseconds".to_string(),
            ("us" | "µs", false) => "microsecond".to_string(),
            ("ns", true) => "nanoseconds".to_string(),
            ("ns", false) => "nanosecond".to_string(),
            ("min" | "m", true) => "minutes".to_string(),
            ("min" | "m", false) => "minute".to_string(),
            ("h", true) => "hours".to_string(),
            ("h", false) => "hour".to_string(),
            ("d", true) => "days".to_string(),
            ("d", false) => "day".to_string(),
            ("By" | "B", true) => "bytes".to_string(),
            ("By" | "B", false) => "byte".to_string(),
            ("KiBy", true) => "kibibytes".to_string(),
            ("MiBy", true) => "mebibytes".to_string(),
            ("GiBy", true) => "gibibytes".to_string(),
            ("TiBy", true) => "tebibytes".to_string(),
            ("KBy", true) => "kilobytes".to_string(),
            ("MBy", true) => "megabytes".to_string(),
            ("GBy", true) => "gigabytes".to_string(),
            ("TBy", true) => "terabytes".to_string(),
            ("%", _) => "percent".to_string(),
            ("Hz", _) => "hertz".to_string(),
            ("V", true) => "volts".to_string(),
            ("A", true) => "amperes".to_string(),
            ("W", true) => "watts".to_string(),
            ("J", true) => "joules".to_string(),
            ("Cel", _) => "celsius".to_string(),
            _ => to_promql_label_name(p),
        }
    };
    if let Some((num, den)) = trimmed.split_once('/') {
        let main = map_part(num, true);
        let per = map_part(den, false);
        match (main.is_empty(), per.is_empty()) {
            (false, false) => format!("{main}_per_{per}"),
            (false, true) => main,
            (true, false) => format!("per_{per}"),
            (true, true) => String::new(),
        }
    } else {
        map_part(trimmed, true)
    }
}

/// Each metric's type, help, and unit from ClickHouse `MetricItemV3` enriched
/// with PostgreSQL's `MetricType` catalog (`listPromQLMetricMetadata`).
pub(super) async fn prom_metadata(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(params): AxumQuery<BTreeMap<String, String>>,
) -> Response {
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let requested_metric = params
        .get("metric")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let limit = params
        .get("limit")
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1000)
        .min(1000);

    let mut stmt = Statement::from_sql(
        "SELECT name, any(metricPointType) AS pointType, any(isMonotonic) AS isMonotonic FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.clone());
    stmt.push_sql(" AND retentionDate >= now()");
    if let Some(m) = requested_metric {
        append_promql_metric_name_filter(&mut stmt, m);
    }
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" GROUP BY name LIMIT 1000");

    let mut ch_rows = match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => rows,
        Err(e) => return unexplained_failure(&e, None),
    };

    // Also include live mutable metrics from `MutableMetricItem` (best-effort).
    let mut mut_stmt = Statement::from_sql(
        "SELECT name, any(metricPointType) AS pointType FROM (\
         SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
           argMax(metricPointType, version) AS metricPointType, \
           argMax(retentionDate, version) AS retentionDate, \
           argMax(isDeleted, version) AS isDeleted FROM ",
    );
    mut_stmt.push_identifier(state.client.database());
    mut_stmt.push_sql(".MutableMetricItem WHERE projectId = ");
    mut_stmt.push_param(ChParamType::String, project_id.clone());
    filter.append_to_statement(&mut mut_stmt, "primaryEntityId");
    mut_stmt.push_sql(
        " GROUP BY projectId, name, primaryEntityType, primaryEntityId, metricPointId\
         ) AS mutable_metric_latest WHERE mutable_metric_latest.isDeleted = false \
         AND mutable_metric_latest.retentionDate >= now()",
    );
    if let Some(m) = requested_metric {
        append_promql_metric_name_filter(&mut mut_stmt, m);
    }
    mut_stmt.push_sql(" GROUP BY name LIMIT 1000");
    if let Ok(mut_rows) = state
        .client
        .query_statement_json_values(&mut_stmt, &QuerySettings::suggestion())
        .await
    {
        for row in mut_rows {
            if row
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(is_mutable_metric_name)
            {
                ch_rows.push(row);
            }
        }
    }

    let pg_catalog = match load_pg_metric_type_catalog(&state, &project_id).await {
        Ok(rows) => rows,
        Err(e) => return unexplained_failure(&e, None),
    };

    let mut pg_by_name: HashMap<String, &PgMetricTypeCatalogEntry> =
        HashMap::with_capacity(pg_catalog.len() * 2);
    for entry in &pg_catalog {
        pg_by_name.insert(entry.name.to_ascii_lowercase(), entry);
        pg_by_name.insert(
            to_promql_metric_name(&entry.name).to_ascii_lowercase(),
            entry,
        );
    }

    let mut meta = Map::new();
    for row in &ch_rows {
        if meta.len() >= limit {
            break;
        }
        let Some(name) = row
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let pg_entry = pg_by_name
            .get(&name.to_ascii_lowercase())
            .or_else(|| pg_by_name.get(&to_promql_metric_name(name).to_ascii_lowercase()))
            .copied();
        let point_type = row.get("pointType").and_then(Value::as_str).unwrap_or("");
        let ch_monotonic = row.get("isMonotonic").and_then(Value::as_bool);
        let monotonic = pg_entry.and_then(|e| e.is_monotonic).or(ch_monotonic);
        let mtype = match point_type {
            "Sum" => match monotonic {
                Some(false) => "gauge",
                _ => "counter",
            },
            "Histogram" | "ExponentialHistogram" => "histogram",
            "Summary" => "summary",
            _ => "gauge",
        };
        let raw_unit = pg_entry
            .map(|e| e.raw_unit.as_str())
            .filter(|u| !u.is_empty());
        let family_key = to_prometheus_family_name(
            name,
            raw_unit,
            (!point_type.is_empty()).then_some(point_type),
            monotonic,
        );
        if family_key.is_empty() {
            continue;
        }
        if let Some(m) = requested_metric {
            if !family_key.eq_ignore_ascii_case(m)
                && !name.eq_ignore_ascii_case(m)
                && !to_promql_metric_name(name).eq_ignore_ascii_case(m)
            {
                continue;
            }
        }
        let help = pg_entry.map(|e| e.description.as_str()).unwrap_or("");
        let unit = pg_entry.map(|e| e.unit.as_str()).unwrap_or("");
        meta.entry(family_key).or_insert_with(|| {
            json!([{
                "type": mtype,
                "help": help,
                "unit": unit,
            }])
        });
    }

    // Include PostgreSQL-only MetricType catalog entries when caller has unrestricted
    // project service scope (matching Node's catalog-backed `/api/v1/metadata`).
    let unrestricted_scope = filter.service_ids.is_none()
        && filter
            .excluded_service_ids
            .as_ref()
            .is_none_or(Vec::is_empty);
    if unrestricted_scope {
        for entry in &pg_catalog {
            if meta.len() >= limit {
                break;
            }
            let raw_unit = (!entry.raw_unit.is_empty()).then_some(entry.raw_unit.as_str());
            let family_key =
                to_prometheus_family_name(&entry.name, raw_unit, None, entry.is_monotonic);
            if family_key.is_empty() {
                continue;
            }
            let prom_plain = to_promql_metric_name(&entry.name);
            if let Some(m) = requested_metric {
                if !family_key.eq_ignore_ascii_case(m)
                    && !entry.name.eq_ignore_ascii_case(m)
                    && !prom_plain.eq_ignore_ascii_case(m)
                {
                    continue;
                }
            }
            if meta.contains_key(&family_key) {
                continue;
            }
            let mtype = if entry.is_monotonic == Some(true) {
                "counter"
            } else {
                "unknown"
            };
            meta.insert(
                family_key,
                json!([{
                    "type": mtype,
                    "help": entry.description,
                    "unit": entry.unit,
                }]),
            );
        }
    }

    prom_success(Value::Object(meta))
}

pub(super) async fn prom_buildinfo(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_prom_caller(&state, &headers).await {
        return resp;
    }
    prom_success(json!({
        "version": "3.0.0",
        "revision": "oneuptime",
        "branch": "",
        "buildUser": "",
        "buildDate": "",
        "goVersion": "",
    }))
}

pub(super) async fn prom_rules(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_prom_caller(&state, &headers).await {
        return resp;
    }
    prom_success(json!({ "groups": [] }))
}

pub(super) async fn prom_alerts(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_prom_caller(&state, &headers).await {
        return resp;
    }
    prom_success(json!({ "alerts": [] }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_prom_time_ms_rejects_extreme_non_finite_and_out_of_range_values() {
        for bad in [
            "1e30",
            "-1e30",
            "NaN",
            "inf",
            "-inf",
            "Infinity",
            "-1",
            "-0.001",
            "253402300800",
            "99999999999999999999",
            "1969-12-31T23:59:59Z",
        ] {
            let s = bad.to_string();
            assert!(
                parse_prom_time_ms(Some(&s), 1_000).is_err(),
                "expected invalid timestamp error for {bad:?}"
            );
        }
        assert_eq!(parse_prom_time_ms(Some(&"0".to_string()), 999), Ok(0));
        assert_eq!(
            parse_prom_time_ms(Some(&"1700000000.5".to_string()), 0),
            Ok(1_700_000_000_500)
        );
        assert_eq!(
            parse_prom_time_ms(Some(&"9999-12-31T23:59:59.999Z".to_string()), 0),
            Ok(MAX_VALID_TIMESTAMP_MS)
        );
    }

    #[test]
    fn build_prom_range_timestamps_is_overflow_and_infinite_loop_proof() {
        // Near i64::MAX must terminate cleanly without hanging.
        let single = build_prom_range_timestamps(i64::MAX, i64::MAX, 60_000);
        assert_eq!(single, Ok(vec![i64::MAX]));

        // Full signed range width must fail resolution cap cleanly (no wrapping subtraction).
        let huge = build_prom_range_timestamps(i64::MIN, 0, 60_000);
        assert!(huge.is_err());

        // Exact cap boundary: 11,000 points succeeds, 11,001 points fails.
        let at_cap =
            build_prom_range_timestamps(0, (PROMQL_MAX_RANGE_STEPS as i64 - 1) * 1_000, 1_000);
        assert_eq!(at_cap.map(|v| v.len()), Ok(PROMQL_MAX_RANGE_STEPS));

        let over_cap = build_prom_range_timestamps(0, PROMQL_MAX_RANGE_STEPS as i64 * 1_000, 1_000);
        assert!(over_cap.is_err());

        // Inverted range & non-positive step fail cleanly.
        assert!(build_prom_range_timestamps(2_000, 1_000, 1_000).is_err());
        assert!(build_prom_range_timestamps(1_000, 2_000, 0).is_err());
        assert!(build_prom_range_timestamps(1_000, 2_000, -1_000).is_err());
    }

    #[test]
    fn promql_regex_and_label_replace_handle_leading_anchors_and_capture_groups() {
        // Leading `^` without trailing `$` previously reverted strip_suffix fallback back to raw pattern.
        assert!(simple_regex_full_match("^api.*", "api-gateway"));
        assert!(!simple_regex_full_match("^api", "api-gateway"));
        assert!(simple_regex_full_match("err[0-9]+", "err500"));
        assert!(!simple_regex_full_match("err[0-9]+", "errabc"));

        assert_eq!(
            apply_simple_label_replace("prod-api-42", "^([a-z]+)-([a-z]+)-([0-9]+)", "$2:$3:$1"),
            Some("api:42:prod".to_string())
        );
        assert_eq!(
            apply_simple_label_replace(
                "prod-checkout",
                "(?P<env>prod|dev)-(?P<svc>.+)",
                "${svc}_${env}_$$"
            ),
            Some("checkout_prod_$".to_string())
        );
        assert_eq!(
            apply_simple_label_replace("nomatch", "^([0-9]+)$", "$1"),
            None
        );
    }

    #[test]
    fn logfmt_preserves_multibyte_utf8_and_loki_sliding_window_sums_full_range(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let parsed: BTreeMap<String, String> =
            parse_logfmt_pairs(r#"msg="café 🚀 \"ok\"" user=日本語 count=7"#)?
                .into_iter()
                .collect();
        assert_eq!(
            parsed.get("msg").map(String::as_str),
            Some("café 🚀 \"ok\"")
        );
        assert_eq!(parsed.get("user").map(String::as_str), Some("日本語"));
        assert_eq!(parsed.get("count").map(String::as_str), Some("7"));

        // 10 events per 1-minute bucket over 6 minutes; evaluating [5m] at step=1m must yield 50, not 10.
        let buckets: Vec<(i64, f64)> = (0..6).map(|m| (m * 60_000, 10.0)).collect();
        let eval_ts = vec![5 * 60_000, 6 * 60_000];
        let counts = evaluate_sliding_window_buckets(&buckets, &eval_ts, 300_000, 60_000, false);
        assert_eq!(counts.len(), 2);
        assert_eq!(counts[0].value, 50.0);
        assert_eq!(counts[1].value, 50.0);

        let rates = evaluate_sliding_window_buckets(&buckets, &eval_ts, 300_000, 60_000, true);
        assert!((rates[0].value - (50.0 / 300.0)).abs() < 1e-12);
        Ok(())
    }

    #[test]
    fn multi_params_preserves_repeated_match_selectors_and_prometheus_unit_mapping() {
        let params = MultiParams::from_raw_query_and_body(
            Some("match%5B%5D=up%7Benv%3D%22prod%22%7D&match%5B%5D=http_total%7Bcode%3D%22200%22%7D&start=100"),
            &Bytes::new(),
        );
        let selectors = params.match_selectors().unwrap_or_default();
        assert_eq!(selectors.len(), 2);
        assert_eq!(selectors[0].metric_name.as_deref(), Some("up"));
        assert_eq!(selectors[1].metric_name.as_deref(), Some("http_total"));
        assert_eq!(params.get("start").map(String::as_str), Some("100"));

        assert_eq!(to_prometheus_unit("s"), "seconds");
        assert_eq!(to_prometheus_unit("By/s"), "bytes_per_second");
        assert_eq!(to_prometheus_unit("1"), "");
        assert_eq!(to_prometheus_unit("{request}"), "");
        for (raw, expected) in [
            ("ms", "milliseconds"),
            ("us", "microseconds"),
            ("µs", "microseconds"),
            ("ns", "nanoseconds"),
            ("min", "minutes"),
            ("m", "minutes"),
            ("h", "hours"),
            ("d", "days"),
            ("B", "bytes"),
            ("KiBy", "kibibytes"),
            ("MiBy", "mebibytes"),
            ("GiBy", "gibibytes"),
            ("TiBy", "tebibytes"),
            ("KBy", "kilobytes"),
            ("MBy", "megabytes"),
            ("GBy", "gigabytes"),
            ("TBy", "terabytes"),
            ("%", "percent"),
            ("Hz", "hertz"),
            ("V", "volts"),
            ("A", "amperes"),
            ("W", "watts"),
            ("J", "joules"),
            ("Cel", "celsius"),
            ("custom.unit", "custom_unit"),
            ("By/ms", "bytes_per_millisecond"),
            ("By/us", "bytes_per_microsecond"),
            ("By/ns", "bytes_per_nanosecond"),
            ("By/min", "bytes_per_minute"),
            ("By/h", "bytes_per_hour"),
            ("By/d", "bytes_per_day"),
            ("J/B", "joules_per_byte"),
            ("1/s", "per_second"),
            ("By/{req}", "bytes"),
            ("{a}/{b}", ""),
            ("", ""),
        ] {
            assert_eq!(to_prometheus_unit(raw), expected, "unit={raw}");
        }
    }
}
