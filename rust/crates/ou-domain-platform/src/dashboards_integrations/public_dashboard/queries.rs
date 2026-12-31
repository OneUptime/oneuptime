//! Public dashboard query, metrics-aggregate, SLO history, PromQL, master-password,
//! and resource-list route handlers.

use super::*;
use crate::security_data::{promql_did_not_run, QueryAnswer};
use ou_analytics_api::scope::SnappedWindowCache;
use ou_analytics_api::AnalyticsApiError;
use ou_config::js_json::{js_to_string, JsObject, JsValue};
use ou_db_ch::build_bucket_timestamp_select_statement;
use ou_model_hooks::metric_name::stored_metric_name;

/// What the picker of one of the dashboard's Telemetry Attribute variables offers
/// (`/attribute-values`): the values its team is offered. The dashboard's own variables name the
/// attributes and the kinds of resource that are answered, and nothing else a visitor sends
/// changes what is read: what they type (`searchText`) is looked up in what was read.
pub(in super::super) async fn dashboard_attribute_values(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let dash = resolve_dashboard_read_access(&state, &dashboard_id, &headers).await?;
    let req_body = parse_optional_json_object(&body)?;
    let attribute_key = req_body
        .get("attributeKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("attributeKey is required.".to_string()))?;

    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let allowed_keys = collect_dashboard_variable_attribute_keys(&drawn_view_config);
    if !allowed_keys.contains(attribute_key) {
        return Err(PlatformError::BadData(
            "This attribute is not part of this dashboard.".to_string(),
        ));
    }
    let resource_scope = resolve_attribute_value_scope(
        &drawn_view_config,
        attribute_key,
        req_body.get("resourceScope"),
    )?;

    let search = req_body.get("searchText").and_then(Value::as_str);
    let search = search.map(str::trim).unwrap_or_default();

    let mut values: Vec<String> = Vec::new();
    if let Some(ch) = state.store.clickhouse_client() {
        values = state
            .variable_values
            .of_attribute(
                ch,
                &dash.project_id,
                attribute_key,
                resource_scope.as_deref(),
                search,
                state.config.now(),
            )
            .await
            .map_err(|error| match error {
                AnalyticsApiError::BadData(message) => PlatformError::BadData(message),
                other => {
                    tracing::warn!(
                        error = %other,
                        dashboard_id = %dash.id,
                        attribute_key = %attribute_key,
                        "Failed to query ClickHouse attribute values for public dashboard."
                    );
                    PlatformError::Internal(
                        "Failed to query telemetry attribute values for public dashboard."
                            .to_string(),
                    )
                }
            })?;
    }

    Ok(Json(json!({ "values": values })))
}

pub(in super::super) async fn dashboard_metric_types(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let dash = resolve_dashboard_read_access(&state, &dashboard_id, &headers).await?;
    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let allowed_names = collect_public_dashboard_metrics_used(&drawn_view_config);
    if allowed_names.is_empty() {
        return Ok(Json(json!({ "metricTypes": [] })));
    }

    let stored_names: Vec<String> = allowed_names
        .iter()
        .map(|name| stored_metric_name(name))
        .collect();
    let mut metric_types: Vec<Value> = Vec::new();
    if let (Some(pool), Ok(project_uuid)) =
        (state.store.pg_pool(), Uuid::parse_str(&dash.project_id))
    {
        let rows = sqlx::query(
            r#"SELECT "name", "unit", "isMonotonic", "aggregationTemporality"
               FROM "MetricType"
               WHERE "projectId" = $1
                 AND "name" = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY "name" ASC
               LIMIT 10000"#,
        )
        .bind(project_uuid)
        .bind(&stored_names)
        .fetch_all(pool)
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "Failed to load MetricType rows for public dashboard.");
            PlatformError::ServiceUnavailable {
                message: "OneUptime could not reach its database. Please try again in a moment."
                    .to_string(),
                retry_after_secs: None,
            }
        })?;
        for row in rows {
            let name: String = row.try_get("name").unwrap_or_default();
            let unit: Option<String> = row.try_get("unit").ok().flatten();
            let is_monotonic: Option<bool> = row.try_get("isMonotonic").ok().flatten();
            let aggregation_temporality: Option<String> =
                row.try_get("aggregationTemporality").ok().flatten();
            metric_types.push(json!({
                "name": name,
                "unit": unit,
                "isMonotonic": is_monotonic,
                "aggregationTemporality": aggregation_temporality,
            }));
        }
    }

    Ok(Json(json!({ "metricTypes": metric_types })))
}

pub(in super::super) async fn dashboard_metrics_aggregate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let dash = resolve_dashboard_read_access(&state, &dashboard_id, &headers).await?;
    let req_body = parse_optional_json_object(&body)?;
    let aggregate_by = req_body
        .get("aggregateBy")
        .and_then(Value::as_object)
        .ok_or_else(|| PlatformError::BadData("aggregateBy is required.".to_string()))?;

    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let mut agg_req = build_public_metrics_aggregate_request(
        &drawn_view_config,
        &dash.project_id,
        aggregate_by,
        state.config.now(),
    )?;
    ou_wire::order_as_written(&mut agg_req.sort, &body, &["aggregateBy", "sort"]);

    if let Some(ch) = state.store.clickhouse_client() {
        let cache = SnappedWindowCache::new(Arc::clone(&state.workspace_cache));
        let answer =
            execute_public_metrics_aggregate(ch, &cache, &dash.id, &dash.project_id, agg_req)
                .await?;
        return Ok(Json(answer));
    }

    Ok(Json(json!({
        "data": [],
        "truncated": false,
    })))
}

pub(in super::super) async fn resolve_public_slo_target_id(
    state: &PlatformDomainState,
    project_id: &str,
    target: &SloWidgetTarget,
) -> Result<String, PlatformError> {
    match target {
        SloWidgetTarget::Pinned(slo_uuid) => Ok(slo_uuid.to_string()),
        SloWidgetTarget::Selected(slo_name) => {
            if let (Some(pool), Ok(project_uuid)) =
                (state.store.pg_pool(), Uuid::parse_str(project_id))
            {
                let ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "ServiceLevelObjective"
                       WHERE "projectId" = $1
                         AND "name" = $2
                         AND COALESCE("isArchived", FALSE) = FALSE
                         AND "deletedAt" IS NULL
                       LIMIT 2"#,
                )
                .bind(project_uuid)
                .bind(slo_name)
                .fetch_all(pool)
                .await
                .map_err(|err| {
                    tracing::warn!(error = %err, "Failed to resolve public SLO widget by name.");
                    PlatformError::ServiceUnavailable {
                        message:
                            "OneUptime could not reach its database. Please try again in a moment."
                                .to_string(),
                        retry_after_secs: None,
                    }
                })?;
                if ids.len() > 1 {
                    return Err(PlatformError::BadData(
                        "More than one Service Level Objective has this name.".to_string(),
                    ));
                }
                return ids
                    .into_iter()
                    .next()
                    .map(|u| u.to_string())
                    .ok_or_else(|| {
                        PlatformError::NotFound(
                            "No active Service Level Objective has this name.".to_string(),
                        )
                    });
            }
            let matches: Vec<_> = state
                .store
                .list_slos(project_id)
                .await?
                .into_iter()
                .filter(|s| s.name == *slo_name)
                .collect();
            if matches.len() > 1 {
                return Err(PlatformError::BadData(
                    "More than one Service Level Objective has this name.".to_string(),
                ));
            }
            matches.into_iter().next().map(|s| s.id).ok_or_else(|| {
                PlatformError::NotFound(
                    "No active Service Level Objective has this name.".to_string(),
                )
            })
        }
    }
}

pub(in super::super) async fn dashboard_slo_history_aggregate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let dash = resolve_dashboard_read_access(&state, &dashboard_id, &headers).await?;
    let req_body = parse_optional_json_object(&body)?;
    let aggregate_by = req_body
        .get("aggregateBy")
        .filter(|v| !v.is_null())
        .ok_or_else(|| PlatformError::BadData("aggregateBy is required.".to_string()))?;

    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let widget =
        select_public_resource_widget(&drawn_view_config, &["Slo"], req_body.get("componentId"))?;
    let variables: Vec<Value> = resolve_public_slo_history_variables_for_widget(
        &drawn_view_config,
        widget,
        req_body.get("variables"),
    )?
    .iter()
    .map(ValidatedDashboardVariable::to_json_value)
    .collect();
    let policy = build_slo_history_policy(widget, &variables, aggregate_by)?;
    let slo_id = resolve_public_slo_target_id(&state, &dash.project_id, &policy.target).await?;

    let mut data_points: Vec<Value> = Vec::new();
    if let Some(ch) = state.store.clickhouse_client() {
        let point = build_bucket_timestamp_select_statement(
            policy.interval,
            "bucketStart",
            "timestamp",
            policy.timezone.as_deref(),
        )
        .map_err(|err| PlatformError::Internal(err.to_string()))?;
        let mut stmt = Statement::from_sql("SELECT ");
        stmt.append(&point);
        stmt.push_sql(
            ", avg(val) AS value FROM (SELECT bucketStart, argMax(value, version) AS val FROM ",
        );
        stmt.push_identifier(ch.database());
        stmt.push_sql(".SloHistory WHERE projectId = ");
        stmt.push_param(ChParamType::String, dash.project_id.clone());
        stmt.push_sql(" AND sloId = ");
        stmt.push_param(ChParamType::String, slo_id);
        stmt.push_sql(" AND metricName = ");
        stmt.push_param(ChParamType::String, policy.metric_name.to_string());
        stmt.push_sql(" AND bucketStart >= ");
        stmt.push_param(
            ChParamType::DateTime,
            policy.start_date.format("%Y-%m-%d %H:%M:%S").to_string(),
        );
        stmt.push_sql(" AND bucketStart <= ");
        stmt.push_param(
            ChParamType::DateTime,
            policy.end_date.format("%Y-%m-%d %H:%M:%S").to_string(),
        );
        stmt.push_sql(
            " GROUP BY bucketStart) GROUP BY timestamp ORDER BY timestamp ASC LIMIT 10000",
        );

        let rows = ch
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
            .map_err(|err| {
                tracing::warn!(
                    error = %err,
                    dashboard_id = %dash.id,
                    "Failed to query SloHistory from ClickHouse for public dashboard."
                );
                PlatformError::Internal(
                    "Failed to query SLO history for public dashboard.".to_string(),
                )
            })?;
        for row in &rows {
            let Some(ts) = row
                .get("timestamp")
                .and_then(|v| parse_datetime_value(v).ok())
            else {
                continue;
            };
            let value = row
                .get("value")
                .and_then(|v| wire_value_to_f64(v, "SloHistory.value").ok())
                .filter(|v| v.is_finite())
                .unwrap_or(0.0);
            data_points.push(json!({
                "timestamp": ts.to_rfc3339(),
                "value": value,
            }));
        }
    }

    Ok(Json(json!({ "data": data_points })))
}

/// Public-safe PromQL execution on a dashboard (`DashboardAPI`'s `/promql-query`):
/// accepts Node's `{ componentId, queryIndex, startDate, endDate, variables, sort }`
/// (plus legacy `widgetId` fallback alias), runs ONLY the widget's STORED query
/// with validated variable selections over the caller's window, and returns
/// Node's `{ resultKind, result }` shape.
pub(in super::super) async fn dashboard_promql_query(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<QueryAnswer>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::PromQl,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let dash = resolve_dashboard_read_access(&state, &dashboard_id, &headers).await?;

    let component_id = body
        .get("componentId")
        .or_else(|| body.get("widgetId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or_else(|| PlatformError::BadData("componentId is required.".to_string()))?;

    let query_index: usize = match body.get("queryIndex") {
        None | Some(Value::Null) => 0,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| {
                PlatformError::BadData("This query is not part of this widget.".to_string())
            })?,
    };

    let now = state.config.now();
    let has_start = body.get("startDate").is_some_and(|v| !v.is_null());
    let has_end = body.get("endDate").is_some_and(|v| !v.is_null());
    let (start_date, end_date) = if has_start || has_end {
        let start = body
            .get("startDate")
            .and_then(Value::as_str)
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&chrono::Utc))
            .ok_or_else(|| {
                PlatformError::BadData(
                    "A valid startDate and endDate are required (startDate must be before endDate)."
                        .to_string(),
                )
            })?;
        let end = body
            .get("endDate")
            .and_then(Value::as_str)
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&chrono::Utc))
            .ok_or_else(|| {
                PlatformError::BadData(
                    "A valid startDate and endDate are required (startDate must be before endDate)."
                        .to_string(),
                )
            })?;
        if start >= end {
            return Err(PlatformError::BadData(
                "A valid startDate and endDate are required (startDate must be before endDate)."
                    .to_string(),
            ));
        }
        (start, end)
    } else {
        (now - chrono::Duration::hours(1), now)
    };

    let drawn_widgets = extract_drawn_data_source_widgets(&dash.view_config);
    let drawn_widget = drawn_widgets
        .iter()
        .find(|w| w.component_id == component_id);
    let (raw_stored_query, result_kind, widget_component_type, query_legend) = if let Some(widget) =
        drawn_widget
    {
        let query = widget.queries.get(query_index).ok_or_else(|| {
            PlatformError::BadData("This query is not part of this widget.".to_string())
        })?;
        let legend = widget
            .query_legends
            .get(query_index)
            .and_then(Option::as_deref);
        (
            query.as_str(),
            widget.result_kind,
            widget.component_type.as_str(),
            legend,
        )
    } else if query_index == 0 {
        let query = dash
            .stored_promql_queries
            .get(component_id)
            .ok_or_else(|| {
                PlatformError::NotFound("This widget is not part of this dashboard.".to_string())
            })?;
        (query.as_str(), "TimeSeries", "DataSourceChart", None)
    } else {
        return Err(PlatformError::NotFound(
            "This widget is not part of this dashboard.".to_string(),
        ));
    };

    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let variables = resolve_public_promql_variables(
        &drawn_view_config,
        body.get("variables"),
        raw_stored_query,
    )?;
    let interpolated = interpolate_promql_variables(raw_stored_query, &variables)?;
    if interpolated.chars().count() > 100_000 {
        return Err(PlatformError::BadData(
            "This widget's query is too long to run.".to_string(),
        ));
    }

    let answer = state
        .data_source_executor
        .execute_query(DataSourceQueryRequest {
            project_id: &dash.project_id,
            source: None,
            query: &interpolated,
            result_kind,
            start_date,
            end_date,
            step_in_seconds: None,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        })
        .await
        .map_err(|why| promql_did_not_run(&why))?;
    let JsValue::Object(result) = answer.result else {
        return Err(PlatformError::failed(
            "The query of a dashboard's widget has no answer.",
        ));
    };
    let result = if answer.result_kind.eq_ignore_ascii_case("Table") {
        let stored_settings = drawn_widget.map(|widget| &widget.arguments);
        let requested_sort = body
            .get(DASHBOARD_WIDGET_SORT_REQUEST_FIELD)
            .or_else(|| body.get("sort"));
        shape_data_source_table_result(result, stored_settings, requested_sort)
    } else {
        shape_promql_time_series_result(result, widget_component_type, query_legend)
    };
    Ok(Json(QueryAnswer {
        result_kind: answer.result_kind,
        result: JsValue::Object(result),
    }))
}

pub(in super::super) async fn dashboard_master_password(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    limit_password_attempts(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::MasterPassword,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let supplied = body
        .get("password")
        .and_then(Value::as_str)
        .filter(|password| !password.is_empty())
        .ok_or_else(|| PlatformError::BadData("Master password is required.".to_string()))?;
    // The public link's answer comes first: a dashboard it answers nobody for has nothing to
    // unlock, and a visitor its IP allow list refuses tries no password.
    let dash = dashboard_of_link(&state, &dashboard_id).await?;
    let (access, _) = public_dashboard_access(&state, &headers, dash.as_ref()).await?;
    let dash = match (access, dash) {
        (PublicDashboardAccess::Forbidden(message), _) => {
            return Err(PlatformError::Forbidden(message))
        }
        (PublicDashboardAccess::NotFound, _) | (_, None) => return Err(dashboard_not_found()),
        (_, Some(dash)) => dash,
    };
    let stored = dash
        .master_password
        .as_ref()
        .filter(|_| is_dashboard_master_password_required(&dash))
        .ok_or_else(|| {
            PlatformError::BadData(
                "Master password has not been configured for this dashboard.".to_string(),
            )
        })?;
    let Some(maybe_upgraded) = verify_and_upgrade_master_password(supplied, stored, &state.config)
    else {
        return Err(PlatformError::BadData(
            DASHBOARD_MASTER_PASSWORD_INVALID.to_string(),
        ));
    };
    let mut effective_hash = stored.hash.clone();
    if let Some(upgraded) = maybe_upgraded {
        let upgraded_hash = upgraded.hash.clone();
        match state
            .store
            .update_dashboard_master_password(&dash.id, upgraded)
            .await
        {
            Ok(()) => effective_hash = upgraded_hash,
            Err(err) => {
                tracing::warn!(
                    dashboard_id = %dash.id,
                    error = %err,
                    "Failed to persist upgraded dashboard master password hash."
                );
            }
        }
    }
    if state.config.token_signing_key.trim().is_empty() {
        return Err(PlatformError::Internal(
            "Token signing key is not configured.".to_string(),
        ));
    }
    let pwv = ou_crypto::credential_version_tag(
        &state.config.token_signing_key,
        "dashboard-master-password-v1",
        &dash.id,
        &effective_hash,
    );
    let claims = DashboardMasterPasswordClaims {
        dashboard_id: dash.id.clone(),
        kind: DASHBOARD_MASTER_PASSWORD_COOKIE.to_string(),
        exp: state.config.now().timestamp() + DASHBOARD_MASTER_PASSWORD_COOKIE_MAX_AGE_SECS,
        pwv: Some(pwv),
    };
    let token = sign_hs256_jwt(&claims, &state.config.token_signing_key).map_err(|err| {
        PlatformError::Internal(format!("Failed to sign master password token: {err}"))
    })?;
    let secure = if is_https_request(&headers, &state.config) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{}={token}; Max-Age={DASHBOARD_MASTER_PASSWORD_COOKIE_MAX_AGE_SECS}; Path=/; HttpOnly; SameSite=Lax{secure}",
        dashboard_master_password_cookie_name(&dash.id)
    );
    let cookie =
        HeaderValue::from_str(&cookie).map_err(|err| PlatformError::Internal(err.to_string()))?;
    Ok((
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "authenticated": true, "dashboardId": dash.id })),
    )
        .into_response())
}

/// What one widget of a public dashboard lists, as Node served it
/// (`DashboardAPI.servePublicResourceList`): the dashboard as the link lets the visitor in, the
/// one widget of the resource's types the page draws under the id it asks with, and the read
/// that widget's own settings make (`PublicDashboardResourceListPolicy`), held to the
/// dashboard's project: from PostgreSQL, or a trace or log list's from the telemetry store.
/// Nothing the visitor sends picks the records, the columns or the order, beside a column the
/// widget can be sorted by, the picks of the dashboard's own variables, and the time window a
/// trace or log list shows.
pub(in super::super) async fn dashboard_resource_list(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((dashboard_id, resource_type)): Path<(String, String)>,
    RawQuery(raw_query): RawQuery,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let Some(resource) = find_public_dashboard_resource(&resource_type) else {
        return Err(PlatformError::BadData(format!(
            "Unsupported dashboard resource type: {resource_type}"
        )));
    };
    let dash = resolve_dashboard_read_access(&state, &dashboard_id, &headers).await?;
    let req_body = parse_optional_json_object(&body)?;

    // The widget and the variables as the public page draws them.
    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let widget = select_public_resource_widget(
        &drawn_view_config,
        resource.widgets,
        req_body.get("componentId"),
    )?;
    let drawn_variables = read_drawn_variables(&drawn_view_config);
    // Of the visitor's `query`, a trace or log list reads only the window it shows.
    let policy = build_resource_list_policy(
        widget,
        &drawn_variables,
        req_body.get("variables"),
        req_body.get("query"),
        req_body.get(DASHBOARD_WIDGET_SORT_REQUEST_FIELD),
    )?;
    if policy.resource_type != resource_type {
        return Err(PlatformError::BadData(
            PUBLIC_RESOURCE_NOT_ON_DASHBOARD_MESSAGE.to_string(),
        ));
    }
    let (skip, limit) = read_list_page(raw_query.as_deref())?;

    let rows = match (resource.store, state.store.pg_pool()) {
        (ResourceStore::Telemetry(table_name), pg_pool) => {
            // The project is the read's last word here too.
            let mut query = policy.query.clone();
            query.insert(
                "projectId".to_string(),
                Value::String(dash.project_id.clone()),
            );
            let steps = policy.read_steps(&query);
            let store = TelemetryStore {
                client: state.store.clickhouse_client(),
                pg_pool,
                encryption_secret: &state.config.encryption_secret,
            };
            read_telemetry_list(store, table_name, &dash.project_id, &steps, &policy).await?
        }
        (ResourceStore::Postgres(table_name), Some(pool)) => {
            let service = dashboard_pg_service(pool, &state);
            let mut query = policy.query.clone();
            // A root read passes the incident and alert services' own privacy: a public
            // dashboard shows public rows only, never private ones.
            if resource_type == "incident" || resource_type == "alert" {
                query.insert(
                    "isPrivate".to_string(),
                    json!({ "_type": "EqualToOrNull", "value": false }),
                );
            }
            if let Some(filter) = policy.resolved_state_filter {
                let (state_table, state_column) = match resource_type.as_str() {
                    "incident" => ("IncidentState", "currentIncidentStateId"),
                    _ => ("AlertState", "currentAlertStateId"),
                };
                let state_ids =
                    resolved_state_ids(&service, state_table, &dash.project_id, filter).await?;
                keep_to_states(&mut query, state_column, &state_ids);
            }
            // The project is the read's last word: neither the request nor a widget redirects
            // it to another project.
            query.insert(
                "projectId".to_string(),
                Value::String(dash.project_id.clone()),
            );
            let steps = policy.read_steps(&query);
            read_resource_list(
                pool,
                &service,
                table_name,
                &dash.project_id,
                &steps,
                &policy,
            )
            .await?
        }
        (ResourceStore::Postgres(_), None) => {
            in_memory_resource_rows(&state, &dash, &policy).await?
        }
    };

    let count = rows.len();
    Ok(Json(json!({
        "data": rows,
        "count": count,
        "skip": skip,
        "limit": limit,
    })))
}

/// What `?skip=` and `?limit=` say, as a list answer repeats them (`ListData`, each read as a
/// `PositiveNumber` reads `parseInt`'s answer): the number, `null` for none at all, and a
/// refusal for one below zero. Absent, a list starts at 0 and holds `DEFAULT_LIMIT`.
pub(in super::super) fn read_list_page(
    raw_query: Option<&str>,
) -> Result<(Value, Value), PlatformError> {
    let mut skip: Option<String> = None;
    let mut limit: Option<String> = None;
    for (key, value) in url::form_urlencoded::parse(raw_query.unwrap_or_default().as_bytes()) {
        let slot = match key.as_ref() {
            "skip" => &mut skip,
            "limit" => &mut limit,
            _ => continue,
        };
        // A parameter given twice reads as its values joined, as Express hands them.
        match slot {
            Some(existing) => {
                existing.push(',');
                existing.push_str(&value);
            }
            None => *slot = Some(value.into_owned()),
        }
    }
    let read = |text: Option<String>, absent: u64| -> Result<Value, PlatformError> {
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            return Ok(json!(absent));
        };
        match js_parse_int(&text) {
            None => Ok(Value::Null),
            Some(n) if n < 0 => Err(PlatformError::BadData(
                "positiveNumber cannot be less than 0".to_string(),
            )),
            Some(n) => Ok(json!(n)),
        }
    };
    Ok((
        read(skip, 0)?,
        read(limit, u64::from(ou_wire::DEFAULT_LIMIT))?,
    ))
}

/// JavaScript's `parseInt(text, 10)`: the leading whole number, `None` for `NaN`.
pub(in super::super) fn js_parse_int(text: &str) -> Option<i64> {
    ou_config::js::parse_int_i64(text)
}

/// A store without PostgreSQL (the test double) keeps the SLOs it was handed and no other
/// record a list widget shows: it lists those SLOs as the widget names them, and nothing else.
pub(in super::super) async fn in_memory_resource_rows(
    state: &PlatformDomainState,
    dash: &DashboardRecord,
    policy: &ResourceListPolicy,
) -> Result<Vec<Value>, PlatformError> {
    let limit = policy.limit as usize;
    match (policy.resource_type, &policy.slo_target) {
        ("slo", Some(SloTarget::Pinned(slo_id))) => Ok(state
            .store
            .get_slo(&dash.project_id, &slo_id.to_string())
            .await?
            .iter()
            .map(format_public_slo_record)
            .collect()),
        ("slo", Some(SloTarget::Selected(slo_name))) => Ok(state
            .store
            .list_slos(&dash.project_id)
            .await?
            .iter()
            .filter(|slo| slo.name == *slo_name)
            .take(limit)
            .map(format_public_slo_record)
            .collect()),
        ("slo-list", _) => Ok(state
            .store
            .list_slos(&dash.project_id)
            .await?
            .iter()
            .take(limit)
            .map(format_public_slo_record)
            .collect()),
        _ => Ok(Vec::new()),
    }
}

pub(in super::super) fn compare_natural_ci(a: &str, b: &str) -> Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let a_start = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let b_start = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let a_trimmed = &ab[a_start..i];
            let b_trimmed = &bb[b_start..j];
            let a_sig = a_trimmed
                .iter()
                .position(|&c| c != b'0')
                .map_or(&b"0"[..], |p| &a_trimmed[p..]);
            let b_sig = b_trimmed
                .iter()
                .position(|&c| c != b'0')
                .map_or(&b"0"[..], |p| &b_trimmed[p..]);
            let ord = a_sig.len().cmp(&b_sig.len()).then_with(|| a_sig.cmp(b_sig));
            if ord != Ordering::Equal {
                return ord;
            }
            continue;
        }
        let ac = a[i..].chars().next();
        let bc = b[j..].chars().next();
        match (ac, bc) {
            (Some(ca), Some(cb)) => {
                let ord = ca.to_lowercase().cmp(cb.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                i += ca.len_utf8();
                j += cb.len_utf8();
            }
            _ => break,
        }
    }
    (ab.len() - i).cmp(&(bb.len() - j))
}

pub(in super::super) fn parse_positive_max_rows(value: Option<&Value>) -> Option<usize> {
    let raw = value?;
    let n = match raw {
        Value::Number(num) => num.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    usize::try_from(n.floor() as u64).ok().filter(|&v| v > 0)
}

/// Applies Node's `PublicDashboardPromQLPolicy.shapeTable` (`sortDataSourceTableRows`
/// then `capDataSourceTableRows`) to a `DataSourceTable` answer, by the widget's settings as they
/// are stored, and leaves out what its settings hide (#22006). The widget's own sort may go by a
/// hidden column. A visitor's goes by one they see: any other order would tell of its values.
pub(in super::super) fn shape_data_source_table_result(
    mut result: JsObject,
    stored_settings: Option<&Map<String, Value>>,
    requested_sort: Option<&Value>,
) -> JsObject {
    let table = stored_settings
        .map(DataSourceTableColumns::of)
        .unwrap_or_default();
    let columns = result.get("columns").and_then(JsValue::as_array);
    let columns = columns.unwrap_or_default();
    let of_a_column = |choice: Option<&Value>, may_be_hidden: bool| {
        let choice = parse_data_source_sort_choice(choice)?;
        let mut columns = columns.iter();
        let column = columns.find(|column| column["key"] == choice.0.as_str())?;
        (may_be_hidden || table.shows(column)).then_some(choice)
    };
    let own_sort = stored_settings.and_then(|settings| settings.get("sort"));
    let sort = of_a_column(requested_sort, false).or_else(|| of_a_column(own_sort, true));

    if let Some(JsValue::Array(mut rows)) = result.take("rows") {
        if let Some((column, descending)) = sort {
            rows.sort_by(|a, b| {
                let (a, b) = (&a[column.as_str()], &b[column.as_str()]);
                let is_empty = |cell: &JsValue| cell.is_null() || *cell == "";
                if is_empty(a) || is_empty(b) {
                    return is_empty(a).cmp(&is_empty(b));
                }
                let order = match (a, b) {
                    (JsValue::Number(a), JsValue::Number(b)) => {
                        a.partial_cmp(b).unwrap_or(Ordering::Equal)
                    }
                    _ => compare_natural_ci(&js_to_string(a), &js_to_string(b)),
                };
                if descending {
                    order.reverse()
                } else {
                    order
                }
            });
        }
        let max_rows = stored_settings.and_then(|settings| settings.get("maxRows"));
        if let Some(max_rows) = parse_positive_max_rows(max_rows) {
            rows.truncate(max_rows);
        }
        result.insert("rows".to_string(), JsValue::Array(rows));
    }
    table.keep_shown_in_answer(&mut result);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{DashboardRecord, HashedSecret, InMemoryPlatformStore, PlatformConfig};
    use axum::http::HeaderMap;

    #[test]
    fn public_dashboard_query_helpers_and_table_shaping_cover_all_branches() {
        assert_eq!(compare_natural_ci("host-02", "host-10"), Ordering::Less);
        assert_eq!(compare_natural_ci("host-002a", "host-2b"), Ordering::Less);
        assert_eq!(compare_natural_ci("Host", "host-1"), Ordering::Less);
        assert_eq!(compare_natural_ci("abc", "abc"), Ordering::Equal);

        assert_eq!(parse_positive_max_rows(None), None);
        assert_eq!(parse_positive_max_rows(Some(&json!(0))), None);
        assert_eq!(parse_positive_max_rows(Some(&json!(-5))), None);
        assert_eq!(parse_positive_max_rows(Some(&json!("abc"))), None);
        assert_eq!(parse_positive_max_rows(Some(&json!(true))), None);
        assert_eq!(parse_positive_max_rows(Some(&json!(3.9))), Some(3));
        assert_eq!(parse_positive_max_rows(Some(&json!(" 2 "))), Some(2));

        let table = |rows: Value, args: Option<Value>, asked: Option<Value>| {
            let columns = ["name", "score", "flag"].map(|key| json!({ "key": key, "title": key }));
            let table = json!({ "columns": columns, "rows": rows, "truncated": true });
            let args = args.as_ref().and_then(Value::as_object);
            let table = table.as_object().cloned().unwrap_or_default().into();
            let table = shape_data_source_table_result(table, args, asked.as_ref());
            assert_eq!(table.keys(), ["columns", "rows", "truncated"]);
            let shown = table.get("rows").and_then(JsValue::as_array);
            let names = shown
                .into_iter()
                .flatten()
                .map(|row| js_to_string(&row["name"]));
            names.collect::<Vec<_>>().join(" ")
        };
        let rows = json!([
            {"name": "", "score": 10, "flag": true},
            {"name": "node-10", "score": 2, "flag": false},
            {"name": "node-2", "score": 20, "flag": true},
            {"name": "Node-1", "score": null, "flag": false}
        ]);
        for (args, asked, names) in [
            (json!({}), None, " node-10 node-2 Node-1"),
            (json!({ "maxRows": 2 }), None, " node-10"),
            // The visitor's sort when it names a column, else the widget's own.
            (
                json!({ "sort": "name:asc", "maxRows": 3 }),
                Some("unknown:asc"),
                "Node-1 node-2 node-10",
            ),
            (
                json!({ "sort": "name:asc" }),
                Some("name:desc"),
                "node-10 node-2 Node-1 ",
            ),
            (json!({}), Some("score:desc"), "node-2  node-10 Node-1"),
            (json!({}), Some("score:asc"), "node-10  node-2 Node-1"),
            (json!({}), Some("flag:asc"), "node-10 Node-1  node-2"),
        ] {
            let asked = asked.map(|asked| json!(asked));
            let shown = table(rows.clone(), Some(args.clone()), asked.clone());
            assert_eq!(shown, names, "{args} {asked:?}");
        }
        assert_eq!(table(Value::Null, None, None), "");
        assert!(shape_data_source_table_result(JsObject::new(), None, None).is_empty());
    }

    /// #22006: a table may be sorted by a column that it hides. The visitor sees its order, and
    /// neither the column nor a way to ask about its values.
    #[test]
    fn a_table_goes_by_its_hidden_column_and_answers_nothing_of_it() {
        let column = |key: &str| json!({ "key": key, "title": key });
        let row = |link: &str, cost: i64, value: i64| json!({ "link": link, "cost": cost, "value": value, "timestamp": "now" });
        let mut read_at = column("timestamp");
        read_at["isQueryTime"] = json!(true);
        let answer: JsObject = json!({
            "columns": [column("link"), column("cost"), column("value"), read_at],
            "rows": [row("a", 5, 1), row("b", 9, 2), row("c", 7, 3)],
            "truncated": false,
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
        .into();
        let settings = json!({
            "columns": [{ "key": "cost", "isHidden": true }, { "key": "link" }],
            "sort": "cost:desc",
            "maxRows": 2,
        });
        for (asked, shown) in [
            (None, [("b", 2), ("c", 3)]),
            // Not the visitor's to sort by: what the table hides, and the time it was read at.
            (Some("cost:asc"), [("b", 2), ("c", 3)]),
            (Some("timestamp:asc"), [("b", 2), ("c", 3)]),
            (Some("value:asc"), [("a", 1), ("b", 2)]),
        ] {
            let requested = asked.map(|asked| json!(asked));
            let result = shape_data_source_table_result(
                answer.clone(),
                settings.as_object(),
                requested.as_ref(),
            );
            let rows = shown.map(|(link, value)| json!({ "link": link, "value": value }));
            assert_eq!(
                JsValue::from(result),
                json!({ "columns": [column("link"), column("value")], "rows": rows, "truncated": false }),
                "{asked:?}"
            );
        }
    }

    #[tokio::test]
    async fn dashboard_master_password_and_metrics_aggregate_cover_error_and_cookie_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mem = Arc::new(InMemoryPlatformStore::new());
        let dash_id = Uuid::new_v4().to_string();
        let blocked_id = Uuid::new_v4().to_string();
        let project_id = Uuid::new_v4().to_string();

        let cfg = PlatformConfig {
            http_protocol: "https".to_string(),
            ..PlatformConfig::default()
        };
        let pw_salt = "fixed-test-salt-16";
        let pw_hash = ou_crypto::hash_password("CorrectHorse!1", pw_salt, &cfg.encryption_secret)
            .map_err(|e| format!("hash failed: {e}"))?;
        let base_dash = DashboardRecord {
            id: dash_id.clone(),
            project_id,
            name: "Public Ops".into(),
            page_title: "Public Ops".into(),
            is_public: true,
            enable_master_password: true,
            master_password: Some(HashedSecret {
                hash: pw_hash,
                salt: Some(pw_salt.to_string()),
            }),
            view_config: json!({
                "_type": "DashboardViewConfig",
                "components": [{
                    "componentId": "m-1",
                    "componentType": "Chart",
                    "arguments": {
                        "metricQueryConfigs": [{ "metricName": "cpu.usage" }]
                    }
                }]
            }),
            ..DashboardRecord::default()
        };
        mem.seed_dashboard(base_dash.clone());

        let mut blocked = base_dash;
        blocked.id = blocked_id.clone();
        blocked.is_project_blocked = true;
        mem.seed_dashboard(blocked);

        let base_state = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState::with_components(
            cfg,
            mem,
            base_state.data_source_executor.clone(),
            base_state.oauth_provider.clone(),
        ));

        // Missing password -> BadData
        assert!(dashboard_master_password(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(HeaderMap::new()),
            Path(dash_id.clone()),
            Json(json!({})),
        )
        .await
        .is_err());

        // Missing dashboard -> NotFound
        assert!(dashboard_master_password(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(HeaderMap::new()),
            Path(Uuid::new_v4().to_string()),
            Json(json!({"password": "x"})),
        )
        .await
        .is_err());

        // Blocked dashboard -> Forbidden
        assert!(dashboard_master_password(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(HeaderMap::new()),
            Path(blocked_id),
            Json(json!({"password": "CorrectHorse!1"})),
        )
        .await
        .is_err());

        // Correct password -> 200 with Secure cookie (Host matches config.host under https)
        let mut https_headers = HeaderMap::new();
        https_headers.insert(header::HOST, HeaderValue::from_str(&state.config.host)?);
        let resp = dashboard_master_password(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(https_headers),
            Path(dash_id.clone()),
            Json(json!({"password": "CorrectHorse!1"})),
        )
        .await?;
        let set_cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .ok_or("expected Set-Cookie")?;
        assert!(set_cookie.contains("; Secure"));

        // Use the returned master-password cookie to hit dashboard_metrics_aggregate (no CH -> empty data).
        let cookie_pair = set_cookie.split(';').next().unwrap_or(set_cookie);
        let mut authed = HeaderMap::new();
        authed.insert(header::COOKIE, HeaderValue::from_str(cookie_pair)?);
        let now = state.config.now();
        let agg = dashboard_metrics_aggregate(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(authed),
            Path(dash_id),
            Bytes::from(
                json!({
                    "aggregateBy": {
                        "query": { "name": "cpu.usage" },
                        "startTimestamp": (now - chrono::Duration::hours(1)).to_rfc3339(),
                        "endTimestamp": now.to_rfc3339(),
                        "aggregationType": "Avg"
                    }
                })
                .to_string(),
            ),
        )
        .await?;
        assert_eq!(agg.0["data"], json!([]));
        assert_eq!(agg.0["truncated"], json!(false));
        Ok(())
    }

    #[tokio::test]
    async fn resolve_public_slo_target_id_handles_pinned_missing_and_duplicate_names(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'PubSloTest', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("pslo-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        let slo_unique = Uuid::new_v4();
        let slo_dup1 = Uuid::new_v4();
        let slo_dup2 = Uuid::new_v4();
        for (sid, name) in [
            (slo_unique, "Unique SLO"),
            (slo_dup1, "Shared SLO"),
            (slo_dup2, "Shared SLO"),
        ] {
            sqlx::query(
                r#"INSERT INTO "ServiceLevelObjective"
                       ("_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage",
                        "windowType", "windowDays", "multiMonitorMode", "sloStatus", "isEnabled",
                        "isArchived", "atRiskThresholdPercentage", "deploymentsAllowed")
                   VALUES ($1, 1, $2, $3, $4, 'Monitor Uptime', 99.9, 'Rolling', 30, 'AnyDown',
                           'Healthy', TRUE, FALSE, 25.0, TRUE)"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(name)
            .bind(format!("slo-{}", sid.simple()))
            .execute(&pool)
            .await?;
        }

        let base = PlatformDomainState::in_memory();
        let pg_store = crate::pg_store::PgPlatformStore::new(pool.clone(), &base.config);
        let pg_state = PlatformDomainState {
            store: Arc::new(pg_store),
            ..base
        };
        let proj_str = project_id.to_string();

        assert_eq!(
            resolve_public_slo_target_id(
                &pg_state,
                &proj_str,
                &SloWidgetTarget::Pinned(slo_unique),
            )
            .await?,
            slo_unique.to_string()
        );
        assert_eq!(
            resolve_public_slo_target_id(
                &pg_state,
                &proj_str,
                &SloWidgetTarget::Selected("Unique SLO".to_string()),
            )
            .await?,
            slo_unique.to_string()
        );
        let dup_err = resolve_public_slo_target_id(
            &pg_state,
            &proj_str,
            &SloWidgetTarget::Selected("Shared SLO".to_string()),
        )
        .await;
        assert!(
            matches!(dup_err, Err(PlatformError::BadData(_))),
            "{dup_err:?}"
        );
        let missing_err = resolve_public_slo_target_id(
            &pg_state,
            &proj_str,
            &SloWidgetTarget::Selected("No Such SLO".to_string()),
        )
        .await;
        assert!(
            matches!(missing_err, Err(PlatformError::NotFound(_))),
            "{missing_err:?}"
        );
        Ok(())
    }
}
