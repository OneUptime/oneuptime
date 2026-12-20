//! Prometheus HTTP API v1 Axum handlers and router.

use super::*;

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

pub(super) fn parse_prom_time_ms(raw: Option<&String>, default_ms: i64) -> Result<i64, String> {
    let Some(s) = raw.map(|v| v.trim()).filter(|v| !v.is_empty()) else {
        return Ok(default_ms);
    };
    if let Ok(secs) = s.parse::<f64>() {
        if secs.is_finite() {
            return Ok((secs * 1000.0).round() as i64);
        }
    }
    parse_datetime_str(s)
        .map(|d| d.timestamp_millis())
        .map_err(|_| format!("invalid timestamp {s:?}"))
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
    let expr = match parse_promql(query_str) {
        Ok(e) => e,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let series = match eval_prom_expr(&state, &project_id, &filter, &expr, &[eval_ms]).await {
        Ok(s) => s,
        Err(e) if e.is_timeout() => {
            return prom_error(StatusCode::GATEWAY_TIMEOUT, "timeout", &e.to_string());
        }
        Err(ClickHouseError::BadQuery(m)) => {
            return prom_error(StatusCode::BAD_REQUEST, "bad_data", &m);
        }
        Err(e) => return unexplained_failure(&e, None),
    };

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
    prom_success(json!({ "resultType": "vector", "result": result }))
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

    let step_count = ((end_ms - start_ms) / step_ms) + 1;
    if step_count > PROMQL_MAX_RANGE_STEPS as i64 {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "exceeded maximum resolution of 11,000 points per timeseries. Try decreasing the query resolution (?step=XX)",
        );
    }

    let mut timestamps = Vec::with_capacity(step_count as usize);
    let mut cur = start_ms;
    while cur <= end_ms {
        timestamps.push(cur);
        cur = cur.saturating_add(step_ms);
    }

    let expr = match parse_promql(query_str) {
        Ok(e) => e,
        Err(e) => return prom_error(StatusCode::BAD_REQUEST, "bad_data", &e),
    };
    let series = match eval_prom_expr(&state, &project_id, &filter, &expr, &timestamps).await {
        Ok(s) => s,
        Err(e) if e.is_timeout() => {
            return prom_error(StatusCode::GATEWAY_TIMEOUT, "timeout", &e.to_string());
        }
        Err(ClickHouseError::BadQuery(m)) => {
            return prom_error(StatusCode::BAD_REQUEST, "bad_data", &m);
        }
        Err(e) => return unexplained_failure(&e, None),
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
    prom_success(json!({ "resultType": "matrix", "result": result }))
}

pub(super) async fn prom_series(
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
    let Some(match_str) = params
        .get("match[]")
        .or_else(|| params.get("match"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return prom_error(
            StatusCode::BAD_REQUEST,
            "bad_data",
            "Send at least one match[] selector, such as match[]=up{job=\"api\"}.",
        );
    };
    let selector = match parse_promql(match_str) {
        Ok(PromExpr::VectorSelector(sel)) => sel,
        _ => {
            return prom_error(
                StatusCode::BAD_REQUEST,
                "bad_data",
                "match[] must be a valid series selector",
            );
        }
    };
    let now_ms = Utc::now().timestamp_millis();
    let start_ms =
        parse_prom_time_ms(params.get("start"), now_ms - 3_600_000).unwrap_or(now_ms - 3_600_000);
    let end_ms = parse_prom_time_ms(params.get("end"), now_ms).unwrap_or(now_ms);

    match fetch_selector_series(&state, &project_id, &filter, &selector, start_ms, end_ms).await {
        Ok(series) => {
            let label_sets: Vec<BTreeMap<String, String>> =
                series.into_iter().map(|s| s.labels).collect();
            prom_success(json!(label_sets))
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

pub(super) async fn prom_labels(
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
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_dt));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_dt));
    stmt.push_sql(" AND retentionDate >= now()");
    if let Some(m) = params
        .get("match[]")
        .or_else(|| params.get("match"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        if let Ok(PromExpr::VectorSelector(sel)) = parse_promql(m) {
            if let Some(ref metric_name) = sel.metric_name {
                append_promql_metric_name_filter(&mut stmt, metric_name);
            }
        }
    }
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY label ASC LIMIT 10000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut labels: BTreeSet<String> = BTreeSet::new();
            labels.insert("__name__".to_string());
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
                    if s == "resource.service.name" {
                        labels.insert("job".to_string());
                    }
                    if s == "resource.service.instance.id" || s == "resource.host.name" {
                        labels.insert("instance".to_string());
                    }
                    let norm = to_promql_label_name(s);
                    if !norm.is_empty() {
                        labels.insert(norm);
                    }
                }
            }
            prom_success(json!(labels.into_iter().collect::<Vec<_>>()))
        }
        Err(e) => unexplained_failure(&e, None),
    }
}

pub(super) async fn prom_label_values(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(label_name): Path<String>,
    AxumQuery(params): AxumQuery<BTreeMap<String, String>>,
) -> Response {
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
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
        stmt.push_sql("SELECT DISTINCT name AS val, any(metricPointType) AS pt FROM ");
    } else if label_name == "job" {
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
        let dot_variant = label_name.replace('_', ".");
        if dot_variant != label_name {
            stmt.push_sql("SELECT DISTINCT if(attributes[");
            stmt.push_text_param(&label_name, ParamOptions::plain());
            stmt.push_sql("] != '', attributes[");
            stmt.push_text_param(&label_name, ParamOptions::plain());
            stmt.push_sql("], attributes[");
            stmt.push_text_param(&dot_variant, ParamOptions::plain());
            stmt.push_sql("]) AS val FROM ");
        } else {
            stmt.push_sql("SELECT DISTINCT attributes[");
            stmt.push_text_param(&label_name, ParamOptions::plain());
            stmt.push_sql("] AS val FROM ");
        }
    }
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_dt));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_dt));
    stmt.push_sql(" AND retentionDate >= now()");
    if let Some(m) = params
        .get("match[]")
        .or_else(|| params.get("match"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        if let Ok(PromExpr::VectorSelector(sel)) = parse_promql(m) {
            if let Some(ref metric_name) = sel.metric_name {
                append_promql_metric_name_filter(&mut stmt, metric_name);
            }
        }
    }
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    if label_name == "__name__" {
        stmt.push_sql(" GROUP BY name ORDER BY val ASC LIMIT 10000");
    } else {
        stmt.push_sql(" ORDER BY val ASC LIMIT 10000");
    }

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
                    if label_name == "__name__" {
                        let base = to_promql_metric_name(v);
                        let pt = r.get("pt").and_then(Value::as_str).unwrap_or("");
                        match pt {
                            "Histogram" => {
                                vals.insert(format!("{base}_bucket"));
                                vals.insert(format!("{base}_count"));
                                vals.insert(format!("{base}_sum"));
                            }
                            "ExponentialHistogram" => {
                                vals.insert(format!("{base}_count"));
                                vals.insert(format!("{base}_sum"));
                            }
                            "Summary" => {
                                vals.insert(base.clone());
                                vals.insert(format!("{base}_count"));
                                vals.insert(format!("{base}_sum"));
                            }
                            _ => {
                                vals.insert(base);
                            }
                        }
                    } else {
                        vals.insert(v.to_string());
                    }
                }
            }
            prom_success(json!(vals.into_iter().collect::<Vec<_>>()))
        }
        Err(e) => unexplained_failure(&e, None),
    }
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

/// Each metric's type, from the points ClickHouse holds.
///
/// Node answers `/metadata` from its metric catalog in Postgres
/// (`listPromQLMetricMetadata`): help from each metric type's description,
/// Prometheus' unit and family name, and "counter" or "unknown" from
/// whether the metric is monotonic. This crate does not read Postgres, and
/// the metric table holds no description or unit, so help and unit are
/// empty here and the names and types are the table's. Porting the catalog
/// is follow-up work.
pub(super) async fn prom_metadata(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    AxumQuery(params): AxumQuery<BTreeMap<String, String>>,
) -> Response {
    let (project_id, filter) = match authorize_prom_caller(&state, &headers).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mut stmt = Statement::from_sql("SELECT name, any(metricPointType) AS pointType FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND retentionDate >= now()");
    if let Some(m) = params.get("metric").filter(|s| !s.is_empty()) {
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(m, ParamOptions::plain());
    }
    filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" GROUP BY name LIMIT 1000");

    match state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await
    {
        Ok(rows) => {
            let mut meta = Map::new();
            for row in rows {
                if let Some(name) = row.get("name").and_then(Value::as_str) {
                    let mtype = match row.get("pointType").and_then(Value::as_str).unwrap_or("") {
                        "Sum" => "counter",
                        "Histogram" | "ExponentialHistogram" => "histogram",
                        "Summary" => "summary",
                        _ => "gauge",
                    };
                    meta.insert(
                        name.to_string(),
                        json!([{
                            "type": mtype,
                            "help": "",
                            "unit": "",
                        }]),
                    );
                }
            }
            prom_success(Value::Object(meta))
        }
        Err(e) => unexplained_failure(&e, None),
    }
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
