//! Wave 6 & 5.9: `DashboardAPI`, `DashboardHeaderCountsAPI`, `DashboardHomeOverviewAPI`,
//! `PublicDashboard` (`/llms.txt` + 404/`noindex` for missing/archived/private),
//! `MattermostAPI`, `VideoCallConnectionAPI`, `VideoCallOAuthAPI` (Zoom, Google Meet,
//! Microsoft Teams), and `TopologyAPI` & telemetry dependency/status/receiving-gaps/rule-run routes.

use crate::state::{DashboardRecord, DataSourceQueryRequest, PlatformDomainState};
use crate::status_pages_forms::{
    llms_txt_ok_response, status_page_llms_not_found_response, status_page_llms_txt_response,
};
use crate::{
    assert_authenticated_project_principal, assert_can_write, extract_principal,
    limit_password_attempts, PlatformError, RequestHeaders,
};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use ou_crypto::timing_safe_equal;
use ou_security::{PublicDashboardRateLimit, PublicDashboardRateLimitBucket};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// PublicDashboard / StatusPage Unified Root /llms.txt
// ============================================================================

/// Renders the `/llms.txt` markdown entry point for a public Dashboard.
pub fn render_public_dashboard_llms_txt(dashboard: &DashboardRecord) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", dashboard.name));
    if !dashboard.description.trim().is_empty() {
        out.push_str(&format!("> {}\n\n", dashboard.description.trim()));
    }
    out.push_str(&format!("Dashboard ID: {}\n", dashboard.id));
    out.push_str(&format!(
        "Stored PromQL Widgets: {}\n",
        dashboard.stored_promql_queries.len()
    ));
    out
}

fn public_not_found_noindex() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            ),
            (
                header::HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex"),
            ),
        ],
        "Not found.",
    )
        .into_response()
}

/// Builds root-level `/llms.txt` (shared StatusPage + PublicDashboard custom domain dispatch)
/// and `/public-dashboard/{dashboardId}/llms.txt`.
pub fn root_public_dashboard_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new().route("/llms.txt", get(root_llms_txt)).route(
        "/public-dashboard/{dashboardId}/llms.txt",
        get(public_dashboard_llms_by_id),
    )
}

async fn root_llms_txt(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Response, PlatformError> {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|h| h.split(':').next().unwrap_or(h).trim())
        .unwrap_or("");
    if !host.is_empty() {
        if let Some(page) = state.store.find_status_page(host).await? {
            if page.is_public && !page.is_archived {
                return Ok(status_page_llms_txt_response(&page, &headers, false));
            }
            return Ok(status_page_llms_not_found_response());
        }
        if let Some(dash) = state.store.find_dashboard(host).await? {
            if dash.is_public && !dash.is_archived {
                return Ok(llms_txt_ok_response(
                    render_public_dashboard_llms_txt(&dash),
                    true,
                ));
            }
            return Ok(public_not_found_noindex());
        }
    }
    Ok(public_not_found_noindex())
}

async fn public_dashboard_llms_by_id(
    State(state): State<Arc<PlatformDomainState>>,
    Path(dashboard_id): Path<String>,
) -> Result<Response, PlatformError> {
    Ok(match state.store.find_dashboard(&dashboard_id).await? {
        Some(dash) if dash.is_public && !dash.is_archived => {
            llms_txt_ok_response(render_public_dashboard_llms_txt(&dash), true)
        }
        _ => public_not_found_noindex(),
    })
}

// ============================================================================
// API Router Mounting (relative to `/api`)
// ============================================================================

/// Builds all Dashboard, Mattermost, VideoCall, and Topology routes (relative to `/api`).
pub fn api_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- DashboardAPI --
        .route(
            "/dashboard/import/convert-query-with-ai",
            post(dashboard_convert_query_with_ai),
        )
        .route("/dashboard/seo/{dashboardIdOrDomain}", get(dashboard_seo))
        .route(
            "/dashboard/favicon/{dashboardIdOrDomain}",
            get(dashboard_favicon),
        )
        .route("/dashboard/logo/{dashboardIdOrDomain}", get(dashboard_logo))
        .route(
            "/dashboard/dark-theme-logo/{dashboardIdOrDomain}",
            get(dashboard_dark_logo),
        )
        .route(
            "/dashboard/overview/{dashboardIdOrDomain}",
            get(dashboard_overview).post(dashboard_overview),
        )
        .route("/dashboard/domain", post(dashboard_domain_lookup))
        .route(
            "/dashboard/metadata/{dashboardId}",
            post(dashboard_metadata),
        )
        .route(
            "/dashboard/view-config/{dashboardId}",
            post(dashboard_view_config),
        )
        .route(
            "/dashboard/attribute-values/{dashboardId}",
            post(dashboard_attribute_values),
        )
        .route(
            "/dashboard/metric-types/{dashboardId}",
            post(dashboard_metric_types),
        )
        .route(
            "/dashboard/metrics-aggregate/{dashboardId}",
            post(dashboard_metrics_aggregate),
        )
        .route(
            "/dashboard/slo-history-aggregate/{dashboardId}",
            post(dashboard_slo_history_aggregate),
        )
        .route(
            "/dashboard/promql-query/{dashboardId}",
            post(dashboard_promql_query),
        )
        .route(
            "/dashboard/master-password/{dashboardId}",
            post(dashboard_master_password),
        )
        .route(
            "/dashboard/resource-list/{dashboardId}/{resourceType}",
            post(dashboard_resource_list),
        )
        .route("/dashboard/header-counts", post(dashboard_header_counts))
        .route("/dashboard/home-overview", post(dashboard_home_overview))
        // -- MattermostAPI --
        .route("/mattermost/teams", post(mattermost_authed_post))
        .route("/mattermost/connect", post(mattermost_authed_post))
        .route("/mattermost/channels/test", post(mattermost_authed_post))
        .route("/mattermost/sign-in-link", post(mattermost_authed_post))
        .route("/mattermost/interactive", post(mattermost_webhook))
        .route("/mattermost/dialog", post(mattermost_webhook))
        .route("/mattermost/connected-teams", get(mattermost_authed_get))
        .route("/mattermost/channels", get(mattermost_authed_get))
        .route("/mattermost/account-suggestion", get(mattermost_authed_get))
        .route("/mattermost/auth/user", get(mattermost_authed_get))
        .route("/mattermost/default-team", put(mattermost_authed_post))
        // -- VideoCallConnectionAPI & VideoCallOAuthAPI --
        .route("/video-call-connection/test", post(video_call_test))
        .route(
            "/video-call-connection/zoom-transcript-reconnect",
            get(video_call_zoom_reconnect),
        )
        .route(
            "/video-call-oauth/{provider}/authorize-url",
            get(video_call_oauth_authorize_url),
        )
        .route(
            "/video-call-oauth/{provider}/callback",
            get(video_call_oauth_callback),
        )
        .route(
            "/video-call-oauth/zoom/events",
            post(video_call_zoom_events),
        )
        // -- TopologyAPI & Telemetry Dependency/Status/Gaps/RuleRun --
        .route("/telemetry/topology/service-map", post(topology_post))
        .route("/telemetry/topology/infrastructure", post(topology_post))
        .route(
            "/telemetry/topology/infrastructure/collection",
            post(topology_post),
        )
        .route(
            "/telemetry/topology/infrastructure/collection-search",
            post(topology_post),
        )
        .route("/telemetry/topology/entity", post(topology_post))
        .route(
            "/telemetry/topology/entity/connections",
            post(topology_post),
        )
        .route("/telemetry/topology/entity/all-time", post(topology_post))
        .route(
            "/telemetry/topology/entity/all-time/connections",
            post(topology_post),
        )
        .route("/telemetry/message-queues/topology", post(topology_post))
        .route(
            "/telemetry/service-dependency-timeseries",
            post(topology_post),
        )
        .route("/telemetry/service-operational-status", post(topology_post))
        .route("/receiving-gaps", post(topology_post))
        .route("/rule-run/{ruleType}/{ruleId}/run", post(rule_run_handler))
}

// ============================================================================
// Dashboard Handlers
// ============================================================================

async fn resolve_accessible_dashboard(
    state: &PlatformDomainState,
    id_or_domain: &str,
    headers: &RequestHeaders,
) -> Result<DashboardRecord, PlatformError> {
    let dash = state
        .store
        .find_dashboard(id_or_domain)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Dashboard not found".to_string()))?;
    if dash.is_archived {
        return Err(PlatformError::NotFound("Dashboard not found".to_string()));
    }
    if !dash.is_public {
        let principal = extract_principal(headers)
            .ok_or_else(|| PlatformError::NotFound("Dashboard not found".to_string()))?;
        if principal.project_id.as_deref() != Some(dash.project_id.as_str()) {
            return Err(PlatformError::NotFound("Dashboard not found".to_string()));
        }
    }
    Ok(dash)
}

async fn dashboard_convert_query_with_ai(
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let query = body
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("query is required.".to_string()))?;
    Ok(Json(json!({
        "projectId": project_id,
        "convertedQuery": query,
    })))
}

async fn dashboard_seo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &id_or_domain, &headers).await?;
    Ok(Json(json!({
        "id": dash.id,
        "title": dash.name,
        "description": dash.description,
        "isPublic": dash.is_public,
    })))
}

async fn dashboard_asset_inner(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    id_or_domain: &str,
    key: &str,
    content_type: &'static str,
) -> Result<Response, PlatformError> {
    let dash = resolve_accessible_dashboard(state, id_or_domain, headers).await?;
    let bytes = dash
        .assets
        .get(key)
        .cloned()
        .ok_or_else(|| PlatformError::NotFound(format!("Dashboard asset {key} not found.")))?;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, HeaderValue::from_static(content_type))],
        bytes,
    )
        .into_response())
}

async fn dashboard_favicon(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    dashboard_asset_inner(&state, &headers, &id_or_domain, "favicon", "image/x-icon").await
}

async fn dashboard_logo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    dashboard_asset_inner(&state, &headers, &id_or_domain, "logo", "image/png").await
}

async fn dashboard_dark_logo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    dashboard_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "dark-theme-logo",
        "image/png",
    )
    .await
}

async fn dashboard_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &id_or_domain, &headers).await?;
    Ok(Json(json!({
        "id": dash.id,
        "name": dash.name,
        "description": dash.description,
        "isPublic": dash.is_public,
        "hasMasterPassword": dash.master_password.is_some(),
        "viewConfig": dash.view_config,
    })))
}

async fn dashboard_domain_lookup(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let domain = body
        .get("domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("domain is required.".to_string()))?;
    let dash = resolve_accessible_dashboard(&state, domain, &headers).await?;
    Ok(Json(json!({ "dashboardId": dash.id, "domain": domain })))
}

async fn dashboard_metadata(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &dashboard_id, &headers).await?;
    Ok(Json(json!({
        "dashboardId": dash.id,
        "name": dash.name,
        "description": dash.description,
    })))
}

async fn dashboard_view_config(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &dashboard_id, &headers).await?;
    Ok(Json(json!({
        "dashboardId": dash.id,
        "viewConfig": dash.view_config,
    })))
}

async fn dashboard_attribute_values(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &dashboard_id, &headers).await?;
    Ok(Json(json!({ "dashboardId": dash.id, "values": [] })))
}

async fn dashboard_metric_types(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &dashboard_id, &headers).await?;
    Ok(Json(json!({ "dashboardId": dash.id, "metricTypes": [] })))
}

async fn dashboard_metrics_aggregate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &dashboard_id, &headers).await?;
    Ok(Json(json!({ "dashboardId": dash.id, "series": [] })))
}

async fn dashboard_slo_history_aggregate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &dashboard_id, &headers).await?;
    let slos = state.store.list_slos(&dash.project_id).await?;
    Ok(Json(json!({
        "dashboardId": dash.id,
        "sloCount": slos.len(),
        "data": [],
    })))
}

/// Public-safe PromQL execution on a dashboard: runs ONLY the widget's STORED query
/// identified by `widgetId`, ignoring any caller-supplied query text!
async fn dashboard_promql_query(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &dashboard_id, &headers).await?;
    let widget_id = body
        .get("widgetId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("widgetId is required.".to_string()))?;
    let stored_query = dash.stored_promql_queries.get(widget_id).ok_or_else(|| {
        PlatformError::NotFound("Stored PromQL widget not found on dashboard.".to_string())
    })?;
    let now = state.config.now();
    let result = state
        .data_source_executor
        .execute_query(DataSourceQueryRequest {
            source: None,
            query: stored_query,
            result_kind: "TimeSeries",
            start_date: now - chrono::Duration::hours(1),
            end_date: now,
            step_in_seconds: Some(60),
            service_ids: None,
            series_labels: None,
        })
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(json!({
        "dashboardId": dash.id,
        "widgetId": widget_id,
        "executedStoredQuery": true,
        "result": result,
    })))
}

async fn dashboard_master_password(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    limit_password_attempts(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::MasterPassword,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let dash = state
        .store
        .find_dashboard(&dashboard_id)
        .await?
        .filter(|d| !d.is_archived)
        .ok_or_else(|| PlatformError::NotFound("Dashboard not found".to_string()))?;
    let expected = dash.master_password.as_deref().ok_or_else(|| {
        PlatformError::BadData("Master password is not enabled on this dashboard.".to_string())
    })?;
    let supplied = body.get("password").and_then(Value::as_str).unwrap_or("");
    if !timing_safe_equal(supplied, expected) {
        return Err(PlatformError::NotAuthenticated(
            "Invalid master password.".to_string(),
        ));
    }
    Ok(Json(
        json!({ "authenticated": true, "dashboardId": dash.id }),
    ))
}

async fn dashboard_resource_list(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((dashboard_id, resource_type)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let dash = resolve_accessible_dashboard(&state, &dashboard_id, &headers).await?;
    Ok(Json(json!({
        "dashboardId": dash.id,
        "resourceType": resource_type,
        "items": [],
    })))
}

async fn dashboard_header_counts(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slos = state.store.list_slos(&project_id).await?;
    let maintenances = state.store.list_scheduled_maintenances(&project_id).await?;
    let security_cases = state.store.list_security_cases(&project_id).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "sloCount": slos.len(),
        "scheduledMaintenanceCount": maintenances.len(),
        "securityCaseCount": security_cases.len(),
    })))
}

async fn dashboard_home_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let slos = state.store.list_slos(&project_id).await?;
    let security_cases = state.store.list_security_cases(&project_id).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "sloCount": slos.len(),
        "securityCaseCount": security_cases.len(),
        "summary": "ok",
    })))
}

// ============================================================================
// Mattermost Handlers
// ============================================================================

async fn mattermost_authed_post(
    headers: RequestHeaders,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "payload": body.map(|b| b.0).unwrap_or(Value::Null),
    })))
}

async fn mattermost_authed_get(headers: RequestHeaders) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(
        json!({ "ok": true, "projectId": project_id, "items": [] }),
    ))
}

async fn mattermost_webhook(body: Option<Json<Value>>) -> Json<Value> {
    Json(json!({
        "ephemeral_text": "Handled by OneUptime",
        "received": body.is_some(),
    }))
}

// ============================================================================
// VideoCall Connection & OAuth Handlers (Zoom / Google Meet / MS Teams)
// ============================================================================

async fn video_call_test(
    headers: RequestHeaders,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "tested": body.is_some(),
    })))
}

async fn video_call_zoom_reconnect(headers: RequestHeaders) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "projectId": project_id,
        "reconnectRequired": false,
    })))
}

fn validate_video_provider(provider: &str) -> Result<&str, PlatformError> {
    match provider {
        "zoom" | "google-meet" | "microsoft-teams" => Ok(provider),
        _ => Err(PlatformError::NotFound(format!(
            "Unsupported video call provider: {provider}"
        ))),
    }
}

async fn video_call_oauth_authorize_url(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(provider): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    let valid_provider = validate_video_provider(&provider)?;
    let state_token = Uuid::new_v4().simple().to_string();
    let url = state
        .oauth_provider
        .authorize_url(valid_provider, &state_token)
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(json!({
        "provider": valid_provider,
        "state": state_token,
        "authorizeUrl": url,
    })))
}

async fn video_call_oauth_callback(
    State(state): State<Arc<PlatformDomainState>>,
    Path(provider): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, PlatformError> {
    let valid_provider = validate_video_provider(&provider)?;
    let code = query.get("code").map(String::as_str).unwrap_or("");
    let state_token = query.get("state").map(String::as_str);
    let result = state
        .oauth_provider
        .handle_callback(valid_provider, code, state_token)
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(result))
}

async fn video_call_zoom_events(
    State(state): State<Arc<PlatformDomainState>>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let result = state
        .oauth_provider
        .handle_webhook_event("zoom", &payload)
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(result))
}

// ============================================================================
// Topology & Telemetry Dependency/Status/Gaps/RuleRun Handlers
// ============================================================================

async fn topology_post(
    headers: RequestHeaders,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "projectId": project_id,
        "nodes": [],
        "edges": [],
        "request": body.map(|b| b.0).unwrap_or(Value::Null),
    })))
}

async fn rule_run_handler(
    headers: RequestHeaders,
    Path((rule_type, rule_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(json!({
        "projectId": project_id,
        "ruleType": rule_type,
        "ruleId": rule_id,
        "ran": true,
    })))
}
