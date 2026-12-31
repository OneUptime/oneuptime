//! Prometheus HTTP API v1 Axum handlers and router.

use super::answers::{instant_answer, json_response, range_answer};
use super::metric_sql::MetricSource;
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

/// What a list says of itself where it may lack something.
const NOT_ALL_LISTED: &str =
    "This list may not be complete: it is made from the newest data in the time \
     range, and a long list is cut. Shorten the time range, or add label matchers, to find the rest.";

/// A list as both APIs answer it.
pub(super) fn list_success(data: Value, is_complete: bool) -> Response {
    let mut answer = json!({ "status": "success", "data": data });
    if !is_complete {
        answer["warnings"] = json!([NOT_ALL_LISTED]);
    }
    Json(answer).into_response()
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
        return Err("The step must be longer than zero, such as 15s or 60.");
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

/// [`authorize_compatible_read`], and one of the requests of the project it reads.
pub(super) async fn authorize_request(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    api: CompatibleQueryApi,
) -> Result<(CallerContext, String, TelemetryServiceFilter), Response> {
    let table = match api {
        CompatibleQueryApi::Prometheus => "MetricItemV3",
        CompatibleQueryApi::Loki => "LogItemV3",
    };
    let reader = authorize_compatible_read(headers, table).await?;
    count_for_project(state, Counted::Request(api), &reader.1)
        .await
        .map_err(|refusal| compatible_query_refusal(api, &refusal))?;
    Ok(reader)
}

/// The project a query reads, and the services the caller may read in it. Only the request is
/// counted: the route counts the query, where it works one out.
pub(super) async fn authorize_query(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    api: CompatibleQueryApi,
) -> Result<(String, TelemetryServiceFilter), Response> {
    let (_caller, project_id, filter) = authorize_request(state, headers, api).await?;
    Ok((project_id, filter))
}

/// Who asks for a list, which is a query each time, and what they may read.
pub(super) async fn authorize_counted_reader(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    api: CompatibleQueryApi,
) -> Result<(CallerContext, String, TelemetryServiceFilter), Response> {
    let reader = authorize_request(state, headers, api).await?;
    count_for_project(state, Counted::Query(api), &reader.1)
        .await
        .map_err(|refusal| compatible_query_refusal(api, &refusal))?;
    Ok(reader)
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

/// What a query is answered with, in the API's own shape.
pub(super) fn query_response(
    api: CompatibleQueryApi,
    answer: Result<Bytes, Unanswered>,
) -> Response {
    match (answer, api) {
        (Ok(answer), _) => json_response(answer),
        (Err(Unanswered::TooMany(refusal)), _) => compatible_query_refusal(api, &refusal),
        (Err(Unanswered::Failed(error)), CompatibleQueryApi::Prometheus) => {
            prom_eval_error_response(error)
        }
        (Err(Unanswered::Failed(error)), CompatibleQueryApi::Loki) => {
            loki_eval_error_response(error)
        }
    }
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
        let mut patterns = QueryPatterns::default();
        self.matches
            .iter()
            .map(|text| {
                parse_series_selector(text, &mut patterns)?.ok_or_else(|| {
                    format!(
                        "match[] takes series selectors, such as up{{job=\"api\"}}, and \"{text}\" is not one."
                    )
                })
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
        PromEvalError::Timeout(m) => prom_error(StatusCode::SERVICE_UNAVAILABLE, "timeout", &m),
        PromEvalError::Storage(refusal) => refusal.into_response(),
        PromEvalError::Internal(detail) => unexplained_failure(&detail, None),
    }
}

/// Reads the series of a query that is asked for from the first of `query_ms` to the second, and
/// answers with what `answer_of` makes of it at `times_ms`.
async fn answer_promql(
    source: MetricSource<'_>,
    expr: RichPromExpr,
    query_ms: (i64, i64),
    times_ms: Vec<i64>,
    answer_of: fn(Evaluation<'_>, &[i64]) -> Result<String, PromEvalError>,
) -> Result<String, PromEvalError> {
    let series = SeriesBySelector::read(source, &expr, query_ms).await?;
    work_out(move |time| {
        let evaluation = Evaluation::of(&expr, &series, query_ms, time);
        answer_of(evaluation, &times_ms)
    })
    .await
}

pub(super) async fn prom_query(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let api = CompatibleQueryApi::Prometheus;
    let (project_id, filter) = match authorize_query(&state, &headers, api).await {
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

    let asked = CompatibleAnswerKey {
        api,
        route: CompatibleAnswerRoute::Query,
        project_id: &project_id,
        service_filter: &filter,
        start_ms: eval_ms,
        end_ms: eval_ms,
        now_ms,
        exact_window: None,
        parameters: json!({ "query": query_str }),
    };
    let source = MetricSource {
        store: state.as_ref().into(),
        project_id: &project_id,
        service_filter: &filter,
        origins: None,
    };
    let query_ms = (eval_ms, eval_ms);
    let work = || answer_promql(source, expr, query_ms, vec![eval_ms], instant_answer);
    query_response(api, kept_answer(&state, &asked, work).await)
}

/// When a range query is to be worked out: every `step_ms` from the first time to the last.
struct AskedRange {
    start_ms: i64,
    end_ms: i64,
    step_ms: i64,
    times_ms: Vec<i64>,
}

impl AskedRange {
    /// Reads it from the parameters of a request. Each must be there: with a time or a step of
    /// our own choice we would answer another question.
    fn of(params: &BTreeMap<String, String>) -> Result<Self, String> {
        let given = |name: &str| params.get(name).filter(|value| !value.trim().is_empty());
        let start = given("start").ok_or("The start parameter is required.")?;
        let end = given("end").ok_or("The end parameter is required.")?;
        let step = given("step").ok_or("The step parameter is required, such as 15s.")?;
        let start_ms = parse_prom_time_ms(Some(start), 0)?;
        let end_ms = parse_prom_time_ms(Some(end), 0)?;
        let step_ms = parse_duration_ms(step).ok_or_else(|| {
            let step = step.trim();
            format!(
                "The step parameter \"{step}\" is not a duration. Send seconds, such as 15, or a \
                 duration, such as 15s or 1m."
            )
        })?;
        Ok(Self {
            start_ms,
            end_ms,
            step_ms,
            times_ms: build_prom_range_timestamps(start_ms, end_ms, step_ms)?,
        })
    }
}

pub(super) async fn prom_query_range(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(query_params): AxumQuery<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    let params = merge_query_and_body_params(query_params, &body);
    let api = CompatibleQueryApi::Prometheus;
    let (project_id, filter) = match authorize_query(&state, &headers, api).await {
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
    let AskedRange {
        start_ms,
        end_ms,
        step_ms,
        times_ms,
    } = match AskedRange::of(&params) {
        Ok(range) => range,
        Err(refusal) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &refusal),
    };

    let expr = match parse_promql_rich(query_str) {
        Ok(e) => e,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    if let Err(refusal) = check_is_charted(&expr) {
        return prom_eval_error_response(refusal);
    }

    let asked = CompatibleAnswerKey {
        api,
        route: CompatibleAnswerRoute::QueryRange,
        project_id: &project_id,
        service_filter: &filter,
        start_ms,
        end_ms,
        now_ms,
        exact_window: None,
        parameters: json!({ "query": query_str, "stepMs": step_ms }),
    };
    let source = MetricSource {
        store: state.as_ref().into(),
        project_id: &project_id,
        service_filter: &filter,
        origins: None,
    };
    let work = || answer_promql(source, expr, (start_ms, end_ms), times_ms, range_answer);
    query_response(api, kept_answer(&state, &asked, work).await)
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
        for (pattern, value, is_match) in [
            ("^api.*", "api-gateway", true),
            ("^api", "api-gateway", false),
            ("err[0-9]+", "err500", true),
            ("err[0-9]+", "errabc", false),
        ] {
            let compiled = compile_label_pattern(pattern, 1_000_000);
            assert_eq!(
                compiled.map(|regex| regex.is_match(value)),
                Some(is_match),
                "{pattern} {value}"
            );
        }

        let room = TextRoom::of_megabytes(1);
        let replaced = |value: &str, pattern: &str, replacement: &str| {
            let pattern = GroupedPattern::of(pattern, 10).ok()?;
            apply_simple_label_replace(value, &pattern, replacement, &room).ok()?
        };
        assert_eq!(
            replaced("prod-api-42", "^([a-z]+)-([a-z]+)-([0-9]+)", "$2:$3:$1"),
            Some("api:42:prod".to_string())
        );
        assert_eq!(
            replaced(
                "prod-checkout",
                "(?P<env>prod|dev)-(?P<svc>.+)",
                "${svc}_${env}_$$"
            ),
            Some("checkout_prod_$".to_string())
        );
        assert_eq!(replaced("nomatch", "^([0-9]+)$", "$1"), None);
    }

    #[test]
    fn logfmt_preserves_multibyte_utf8() -> Result<(), Box<dyn std::error::Error>> {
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
