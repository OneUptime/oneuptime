//! Prometheus HTTP API v1 Axum handlers and router.

use super::*;
use crate::scope::CallerContext;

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
async fn authorize_compatible_read(
    headers: &RequestCaller,
    table: &str,
) -> Result<(CallerContext, String, TelemetryServiceFilter), Response> {
    let (caller, project_id, scope) = authorize_guarded_caller(headers, None, table, NO_PROJECT)
        .await
        .map_err(IntoResponse::into_response)?;
    Ok((caller, project_id, scope.to_service_filter(None, None)))
}

/// [`authorize_compatible_read`], then the project's rate: each request to the API is a query
/// too, counted for the project it reads (`CompatibleQueryRateLimit.getMiddleware`, registered
/// after the user middleware and before the handler, so a flood is refused before it reads a
/// row).
pub(super) async fn authorize_counted_reader(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    api: CompatibleQueryApi,
) -> Result<(CallerContext, String, TelemetryServiceFilter), Response> {
    let table = match api {
        CompatibleQueryApi::Prometheus => "MetricItemV3",
        CompatibleQueryApi::Loki => "LogItemV3",
    };
    let (caller, project_id, filter) = authorize_compatible_read(headers, table).await?;
    if let Some(limit) = state.compatible_query_limit() {
        limit
            .consume(api, &project_id)
            .await
            .map_err(|refusal| compatible_query_refusal(api, &refusal))?;
    }
    Ok((caller, project_id, filter))
}

/// [`authorize_counted_reader`] for a read that needs no more of its caller than what they may
/// read.
pub(super) async fn authorize_counted_read(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    api: CompatibleQueryApi,
) -> Result<(String, TelemetryServiceFilter), Response> {
    let (_caller, project_id, filter) = authorize_counted_reader(state, headers, api).await?;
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

    /// The series selectors of `match[]`, or why one of them is none.
    pub(super) fn match_selectors(&self) -> Result<Vec<VectorSelector>, String> {
        self.matches
            .iter()
            .map(|text| match parse_promql(text)? {
                PromExpr::VectorSelector(selector) => Ok(selector),
                _ => Err(format!(
                    "match[] takes series selectors, such as up{{job=\"api\"}}, and \"{text}\" is not one."
                )),
            })
            .collect()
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
        PromEvalError::Internal(detail) => unexplained_failure(&detail, None),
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

/// The series of an answer over a range of time, by their labels.
pub(super) fn series_of_range(val: EvalValue) -> Result<Vec<EvalSeries>, PromEvalError> {
    let mut series = match val {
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
    // By their labels, as Prometheus answers them: `topk` and `sort` order one step alone.
    series.sort_by(|a, b| a.labels.cmp(&b.labels));
    Ok(series)
}

pub(super) fn format_eval_value_range(val: EvalValue) -> Result<Value, PromEvalError> {
    let result: Vec<Value> = series_of_range(val)?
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

pub(super) async fn prom_query_exemplars(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
) -> Response {
    if let Err(resp) = authorize_prom_caller(&state, &headers).await {
        return resp;
    }
    prom_success(json!([]))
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
    use ou_config::TextRoom;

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

        let room = TextRoom::of_megabytes(1);
        for (value, pattern, replacement, replaced) in [
            (
                "prod-api-42",
                "^([a-z]+)-([a-z]+)-([0-9]+)",
                "$2:$3:$1",
                Some("api:42:prod"),
            ),
            (
                "prod-checkout",
                "(?P<env>prod|dev)-(?P<svc>.+)",
                "${svc}_${env}_$$",
                Some("checkout_prod_$"),
            ),
            ("nomatch", "^([0-9]+)$", "$1", None),
        ] {
            assert_eq!(
                apply_simple_label_replace(value, pattern, replacement, &room),
                Ok(replaced.map(str::to_string))
            );
        }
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
    fn multi_params_preserves_repeated_match_selectors() {
        let params = MultiParams::from_raw_query_and_body(
            Some("match%5B%5D=up%7Benv%3D%22prod%22%7D&match%5B%5D=http_total%7Bcode%3D%22200%22%7D&start=100"),
            &Bytes::new(),
        );
        let selectors = params.match_selectors().unwrap_or_default();
        assert_eq!(selectors.len(), 2);
        assert_eq!(selectors[0].metric_name.as_deref(), Some("up"));
        assert_eq!(selectors[1].metric_name.as_deref(), Some("http_total"));
        assert_eq!(params.get("start").map(String::as_str), Some("100"));
    }
}
