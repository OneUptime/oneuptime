//! Telemetry attributes, attribute values, parallel facets, and attribute handlers.

use super::*;

// ============================================================================
// Attributes & Attribute Values (`searchText`, `metricName`, `MutableMetricItem`)
// ============================================================================

pub(super) async fn run_signal_attributes(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&headers, raw_body, sig, 24).await?;
    let metric_name = (sig.table == SIG_METRIC.table)
        .then(|| {
            req.body
                .get("metricName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .flatten();

    let mut stmt = Statement::new();
    if let Some(mname) = metric_name.filter(|n| is_mutable_metric_name(n)) {
        stmt.push_sql(
            "SELECT DISTINCT arrayJoin(attributeKeys) AS attributeKey FROM (\
             SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
               argMax(time, version) AS time, \
               argMax(attributeKeys, version) AS attributeKeys, \
               argMax(retentionDate, version) AS retentionDate, \
               argMax(isDeleted, version) AS isDeleted FROM ",
        );
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, req.project_id.clone());
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(mname, ParamOptions::plain());
        req.service_filter
            .append_to_statement(&mut stmt, "primaryEntityId");
        stmt.push_sql(
            " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
             ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
        );
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
        stmt.push_sql(" ORDER BY attributeKey ASC LIMIT 1000");
    } else {
        stmt.push_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS attributeKey FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".");
        stmt.push_identifier(sig.table);
        append_common_where(&mut stmt, sig, &req)?;
        if let Some(mname) = metric_name {
            stmt.push_sql(" AND name = ");
            stmt.push_text_param(mname, ParamOptions::plain());
        }
        stmt.push_sql(" ORDER BY attributeKey ASC LIMIT 1000");
    }

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let attributes: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("attributeKey")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "attributes": attributes }))).into_response())
}

pub(super) async fn run_signal_attribute_values(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&headers, raw_body, sig, 24).await?;
    let attr_key = req
        .body
        .get("attributeKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("attributeKey is required".into()))?
        .to_string();
    validate_attribute_key(&attr_key)?;

    let search_text = req
        .body
        .get("searchText")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let metric_name = (sig.table == SIG_METRIC.table)
        .then(|| {
            req.body
                .get("metricName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .flatten();

    let mut stmt = Statement::new();
    if let Some(mname) = metric_name.as_ref().filter(|n| is_mutable_metric_name(n)) {
        stmt.push_sql("SELECT DISTINCT attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql(
            "] AS attributeValue FROM (\
             SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
               argMax(time, version) AS time, \
               argMax(attributes, version) AS attributes, \
               argMax(retentionDate, version) AS retentionDate, \
               argMax(isDeleted, version) AS isDeleted FROM ",
        );
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, req.project_id.clone());
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(mname, ParamOptions::plain());
        req.service_filter
            .append_to_statement(&mut stmt, "primaryEntityId");
        stmt.push_sql(
            " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
             ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
        );
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
        stmt.push_sql(" AND mapContains(attributes, ");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql(") AND attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql("] != ''");
        if let Some(ref search) = search_text {
            stmt.push_sql(" AND attributes[");
            stmt.push_text_param(&attr_key, ParamOptions::plain());
            stmt.push_sql("] ILIKE ");
            stmt.push_text_param(
                &format!("%{}%", escape_ilike_pattern(search)),
                ParamOptions::plain(),
            );
        }
        stmt.push_sql(" ORDER BY attributeValue ASC LIMIT 100");
    } else {
        stmt.push_sql("SELECT DISTINCT attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql("] AS attributeValue FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".");
        stmt.push_identifier(sig.table);
        append_common_where(&mut stmt, sig, &req)?;
        if let Some(ref mname) = metric_name {
            stmt.push_sql(" AND name = ");
            stmt.push_text_param(mname, ParamOptions::plain());
        }
        stmt.push_sql(" AND ");
        stmt.append(&rows_with_attribute(&attr_key));
        stmt.push_sql(" AND attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql("] != ''");
        if let Some(ref search) = search_text {
            stmt.push_sql(" AND attributes[");
            stmt.push_text_param(&attr_key, ParamOptions::plain());
            stmt.push_sql("] ILIKE ");
            stmt.push_text_param(
                &format!("%{}%", escape_ilike_pattern(search)),
                ParamOptions::plain(),
            );
        }
        stmt.push_sql(" ORDER BY attributeValue ASC LIMIT 100");
    }

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let mut values: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("attributeValue")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    values.sort();
    values.dedup();
    Ok((StatusCode::OK, Json(json!({ "values": values }))).into_response())
}

// ============================================================================
// Parallel Facets (`timedOutFacets` + `facetSearchText` + Full Signal Filters)
// ============================================================================

pub(super) async fn run_signal_facets(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
    default_facet_keys: &[&str],
    default_hours: i64,
) -> Result<Response, AnalyticsApiError> {
    let req =
        prepare_signal_request_with_default_hours(&headers, raw_body, sig, default_hours).await?;
    let keys: Vec<String> = extract_opt_string_vec(&req.body, "facetKeys")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            default_facet_keys
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        });
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(500)
        .clamp(1, 500);
    let facet_search_map = req
        .body
        .get("facetSearchText")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let metric_names = extract_opt_string_vec(&req.body, "metricNames").unwrap_or_default();
    let use_mutable_metrics =
        sig.table == SIG_METRIC.table && all_mutable_metric_names(&metric_names);

    let table_desc = find_ch_table(sig.table);
    let mut compiled_queries: Vec<(String, Statement)> = Vec::new();
    for key in keys.iter().take(20) {
        let search_filter = facet_search_map
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let is_column = table_desc.is_some_and(|t| t.find_column(key).is_some())
            && bare_identifier(key).is_ok();
        if !is_column {
            validate_attribute_key(key)?;
        }

        let mut stmt = Statement::new();
        if use_mutable_metrics {
            if is_column {
                stmt.push_sql(&format!(
                    "SELECT toString({key}) AS value, count() AS count FROM ("
                ));
            } else {
                stmt.push_sql("SELECT attributes[");
                stmt.push_text_param(key, ParamOptions::plain());
                stmt.push_sql("] AS value, count() AS count FROM (");
            }
            stmt.push_sql(
                "SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
                 argMax(time, version) AS time, \
                 argMax(attributes, version) AS attributes, \
                 argMax(attributeKeys, version) AS attributeKeys, \
                 argMax(metricPointType, version) AS metricPointType, \
                 argMax(retentionDate, version) AS retentionDate, \
                 argMax(isDeleted, version) AS isDeleted FROM ",
            );
            stmt.push_identifier(state.client.database());
            stmt.push_sql(".MutableMetricItem WHERE projectId = ");
            stmt.push_param(ChParamType::String, req.project_id.clone());
            stmt.push_sql(" AND name IN ");
            stmt.push_text_array_param(&metric_names, ParamOptions::plain());
            req.service_filter
                .append_to_statement(&mut stmt, "primaryEntityId");
            stmt.push_sql(
                " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
                 ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
            );
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
            stmt.push_sql(" AND time <= ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
            if let Some(attrs) = req.body.get("attributes").and_then(Value::as_object) {
                append_attribute_filters(&mut stmt, attrs, validate_attribute_key)?;
            }
            if !is_column {
                stmt.push_sql(" AND mapContains(attributes, ");
                stmt.push_text_param(key, ParamOptions::plain());
                stmt.push_sql(")");
            }
        } else {
            if is_column {
                stmt.push_sql(&format!(
                    "SELECT toString({key}) AS value, count() AS count FROM "
                ));
            } else {
                stmt.push_sql("SELECT attributes[");
                stmt.push_text_param(key, ParamOptions::plain());
                stmt.push_sql("] AS value, count() AS count FROM ");
            }
            stmt.push_identifier(state.client.database());
            stmt.push_sql(".");
            stmt.push_identifier(sig.table);
            append_common_where(&mut stmt, sig, &req)?;
            append_signal_filters(&mut stmt, sig, &req.body)?;
            append_originals_only(&mut stmt, sig);
            if !is_column {
                stmt.push_sql(" AND ");
                stmt.append(&rows_with_attribute(key));
            }
        }

        if let Some(search) = search_filter {
            let pat = format!("%{}%", escape_ilike_pattern(search));
            if is_column {
                stmt.push_sql(&format!(" AND toString({key}) ILIKE "));
                stmt.push_text_param(&pat, ParamOptions::plain());
            } else {
                stmt.push_sql(" AND attributes[");
                stmt.push_text_param(key, ParamOptions::plain());
                stmt.push_sql("] ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
            }
        }

        stmt.push_sql(&format!(
            " GROUP BY value HAVING value != '' ORDER BY count DESC LIMIT {limit}"
        ));
        compiled_queries.push((key.clone(), stmt));
    }

    // Run every facet query concurrently so one slow/timed-out key never blocks or fails the rest.
    let mut set: JoinSet<(String, Result<Vec<Value>, ou_db_ch::ClickHouseError>)> = JoinSet::new();
    let settings = QuerySettings::interactive().with_bound_scan_memory(true);
    for (key, stmt) in compiled_queries {
        let client = state.client.clone();
        let s = settings.clone();
        set.spawn(async move {
            let res = client.query_statement_json_values(&stmt, &s).await;
            (key, res)
        });
    }

    let mut results_by_key: HashMap<String, Vec<Value>> = HashMap::new();
    let mut timed_out: Vec<String> = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((key, Ok(rows))) => {
                let formatted: Vec<Value> = rows
                    .iter()
                    .filter_map(Value::as_object)
                    .map(|o| {
                        json!({
                            "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                            "count": json_to_u64(o.get("count")),
                        })
                    })
                    .collect();
                results_by_key.insert(key, formatted);
            }
            Ok((key, Err(_))) => {
                results_by_key.insert(key.clone(), Vec::new());
                timed_out.push(key);
            }
            Err(_) => {}
        }
    }

    let mut facets = Map::new();
    for key in keys.iter().take(20) {
        let arr = results_by_key.remove(key).unwrap_or_default();
        facets.insert(key.clone(), Value::Array(arr));
    }
    timed_out.sort();

    Ok((
        StatusCode::OK,
        Json(json!({
            "facets": facets,
            "timedOutFacets": timed_out,
        })),
    )
        .into_response())
}

// ============================================================================
// Attributes Handlers
// ============================================================================

pub(super) async fn logs_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_LOG).await
}
pub(super) async fn logs_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_LOG).await
}
pub(super) async fn metrics_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_METRIC).await
}
pub(super) async fn metrics_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_METRIC).await
}
pub(super) async fn traces_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_TRACE).await
}
pub(super) async fn traces_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_TRACE).await
}
pub(super) async fn exceptions_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_EXCEPTION).await
}
pub(super) async fn exceptions_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_EXCEPTION).await
}
pub(super) async fn security_events_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_SECURITY).await
}
pub(super) async fn security_events_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_SECURITY).await
}
pub(super) async fn profiles_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_PROFILE).await
}
