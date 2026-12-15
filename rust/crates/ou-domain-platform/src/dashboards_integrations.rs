//! Wave 6 & 5.9: `DashboardAPI`, `DashboardHeaderCountsAPI`, `DashboardHomeOverviewAPI`,
//! `PublicDashboard` (`/llms.txt` + 404/`noindex` for missing/archived/private),
//! `MattermostAPI`, `VideoCallConnectionAPI`, `VideoCallOAuthAPI` (Zoom, Google Meet,
//! Microsoft Teams), and `TopologyAPI` & telemetry dependency/status/receiving-gaps/rule-run routes.

use crate::oauth_state;
use crate::public_dashboard::{
    build_public_component_summaries, build_slo_history_policy,
    collect_public_dashboard_metrics_used, format_public_slo_record, get_drawn_view_config,
    parse_dashboard_theme, read_slo_widget_config, resolve_dashboard_variable_selections,
    sanitize_public_dashboard_view_config, select_public_resource_widget, SloWidgetTarget,
};
use crate::request_transport::is_https_request;
use crate::state::{
    verify_and_upgrade_master_password, DashboardRecord, DataSourceQueryRequest,
    PlatformDomainState, SloStatus,
};
use crate::status_pages_forms::{
    llms_txt_ok_response, status_page_llms_not_found_response, status_page_llms_txt_response,
};
use crate::unserved::{
    refusing, Check, Envelope, Holding, Model, Permissions, TableRead, Unserved,
};
use crate::video_call_oauth;
use crate::{
    assert_authenticated_project_principal, extract_principal, ip_allowlist_allows,
    limit_password_attempts, limit_public_dashboard, PlatformError, RequestHeaders,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, MethodFilter};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ou_base_api::extract_cookie_value;
use ou_crypto::{sign_hs256_jwt, verify_hs256_jwt};
use ou_db_ch::{parse_datetime_value, wire_value_to_f64, ChParamType, QuerySettings, Statement};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::PlanType;
use ou_security::{PublicDashboardRateLimit, PublicDashboardRateLimitBucket};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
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
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
) -> Result<Response, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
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
            refusing(MethodFilter::POST, &CONVERT_QUERY_WITH_AI),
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
            get(dashboard_view_config).post(dashboard_view_config),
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
        .route(
            "/mattermost/teams",
            refusing(MethodFilter::POST, &MATTERMOST_CONNECTING),
        )
        .route(
            "/mattermost/connect",
            refusing(MethodFilter::POST, &MATTERMOST_CONNECTING),
        )
        .route(
            "/mattermost/channels/test",
            refusing(MethodFilter::POST, &MATTERMOST_TEST_SEND),
        )
        .route(
            "/mattermost/sign-in-link",
            refusing(MethodFilter::POST, &MATTERMOST_OF_A_MEMBER),
        )
        .route(
            "/mattermost/interactive",
            refusing(MethodFilter::POST, &MATTERMOST_PRESS),
        )
        .route(
            "/mattermost/dialog",
            refusing(MethodFilter::POST, &MATTERMOST_DIALOG),
        )
        .route(
            "/mattermost/connected-teams",
            refusing(MethodFilter::GET, &MATTERMOST_OF_A_MEMBER),
        )
        .route(
            "/mattermost/channels",
            refusing(MethodFilter::GET, &MATTERMOST_OF_A_MEMBER),
        )
        .route(
            "/mattermost/account-suggestion",
            refusing(MethodFilter::GET, &MATTERMOST_OF_A_MEMBER),
        )
        .route("/mattermost/auth/user", get(mattermost_auth_user))
        .route(
            "/mattermost/default-team",
            refusing(MethodFilter::PUT, &MATTERMOST_DEFAULT_TEAM),
        )
        // -- VideoCallConnectionAPI & VideoCallOAuthAPI --
        .route(
            "/video-call-connection/test",
            refusing(MethodFilter::POST, &VIDEO_CALL_CONNECTION_TEST),
        )
        .route(
            "/video-call-connection/zoom-transcript-reconnect",
            refusing(MethodFilter::GET, &ZOOM_TRANSCRIPT_RECONNECT),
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
        .route(
            "/telemetry/topology/service-map",
            post(crate::topology::post_service_map),
        )
        .route(
            "/telemetry/topology/infrastructure",
            post(crate::topology::post_infrastructure),
        )
        .route(
            "/telemetry/topology/infrastructure/collection",
            post(crate::topology::post_infrastructure_collection),
        )
        .route(
            "/telemetry/topology/infrastructure/collection-search",
            post(crate::topology::post_infrastructure_collection_search),
        )
        .route(
            "/telemetry/topology/entity",
            post(crate::topology::post_entity),
        )
        .route(
            "/telemetry/topology/entity/connections",
            post(crate::topology::post_entity_connections),
        )
        .route(
            "/telemetry/topology/entity/all-time",
            post(crate::topology::post_entity_all_time),
        )
        .route(
            "/telemetry/topology/entity/all-time/connections",
            post(crate::topology::post_entity_all_time_connections),
        )
        .route(
            "/telemetry/message-queues/topology",
            post(crate::message_queue_topology::post_message_queue_topology),
        )
        .route(
            "/telemetry/service-dependency-timeseries",
            refusing(MethodFilter::POST, &SERVICE_DEPENDENCY_TIMESERIES),
        )
        .route(
            "/telemetry/service-operational-status",
            refusing(MethodFilter::POST, &SERVICE_OPERATIONAL_STATUS),
        )
        .route(
            "/receiving-gaps",
            refusing(MethodFilter::POST, &RECEIVING_GAPS),
        )
        .route(
            "/rule-run/{ruleType}/{ruleId}/run",
            refusing(MethodFilter::POST, &RULE_RUN),
        )
}

// ============================================================================
// Dashboard Handlers
// ============================================================================

/// `DASHBOARD_MASTER_PASSWORD_COOKIE_IDENTIFIER`.
const DASHBOARD_MASTER_PASSWORD_COOKIE: &str = "dashboard-master-password";
/// `DASHBOARD_MASTER_PASSWORD_COOKIE_MAX_AGE_IN_DAYS` (7), in seconds.
const DASHBOARD_MASTER_PASSWORD_COOKIE_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;
/// `DASHBOARD_MASTER_PASSWORD_REQUIRED_MESSAGE`.
const DASHBOARD_MASTER_PASSWORD_REQUIRED: &str = "Master password required";
/// `PUBLIC_DASHBOARD_NOT_AVAILABLE_MESSAGE`.
const PUBLIC_DASHBOARD_NOT_AVAILABLE: &str = "This dashboard is not available.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DashboardMasterPasswordClaims {
    dashboard_id: String,
    #[serde(rename = "type")]
    kind: String,
    exp: i64,
}

fn dashboard_master_password_cookie_name(dashboard_id: &str) -> String {
    format!("{DASHBOARD_MASTER_PASSWORD_COOKIE}-{dashboard_id}")
}

fn has_valid_dashboard_master_password_cookie(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    dashboard_id: &str,
) -> bool {
    extract_cookie_value(
        headers,
        &dashboard_master_password_cookie_name(dashboard_id),
    )
    .and_then(|token| {
        verify_hs256_jwt::<DashboardMasterPasswordClaims>(&token, &state.config.token_signing_key)
            .ok()
    })
    .is_some_and(|claims| {
        claims.dashboard_id == dashboard_id
            && claims.kind == DASHBOARD_MASTER_PASSWORD_COOKIE
            && claims.exp > state.config.now().timestamp()
    })
}

fn check_dashboard_ip_allowlist(
    dash: &DashboardRecord,
    headers: &RequestHeaders,
) -> Result<(), PlatformError> {
    if dash.ip_whitelist.is_empty() {
        return Ok(());
    }
    let client_ip = headers.client_ip();
    if !ip_allowlist_allows(&dash.ip_whitelist, client_ip) {
        let message = match client_ip {
            Some(ip) => format!("IP address {ip} is not allowed to access this dashboard."),
            None => "IP address not found in request.".to_string(),
        };
        return Err(PlatformError::Forbidden(message));
    }
    Ok(())
}

/// Resolves a dashboard for discovery / metadata / SEO routes (`/seo`, `/domain`,
/// `/metadata`, `/favicon`), returning `404` when missing, archived, or private
/// without matching project credentials.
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
        if !principal.is_master_admin
            && principal.project_id.as_deref() != Some(dash.project_id.as_str())
        {
            return Err(PlatformError::NotFound("Dashboard not found".to_string()));
        }
        return Ok(dash);
    }
    check_dashboard_ip_allowlist(&dash, headers)?;
    Ok(dash)
}

/// Resolves read access for public dashboard content & widget routes
/// (`DashboardService.hasReadAccess`: `/overview`, `/view-config`,
/// `/resource-list`, `/slo-history-aggregate`, `/attribute-values`,
/// `/metric-types`, `/metrics-aggregate`, `/promql-query`, `/logo`,
/// `/dark-theme-logo`):
/// - Missing or archived -> `404 NotFound("Dashboard not found")`.
/// - Existing but `!dash.is_public`: allows matching authenticated project
///   caller; otherwise returns `401 NotAuthenticated("This dashboard is not available.")`.
/// - Public: enforces IP allowlist (`403`) and master-password unlock cookie (`401`)
///   when `enable_master_password` is enabled.
async fn resolve_dashboard_read_access(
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
        let has_project_access = extract_principal(headers).is_some_and(|principal| {
            principal.is_master_admin
                || principal.project_id.as_deref() == Some(dash.project_id.as_str())
        });
        if !has_project_access {
            return Err(PlatformError::NotAuthenticated(
                PUBLIC_DASHBOARD_NOT_AVAILABLE.to_string(),
            ));
        }
        return Ok(dash);
    }
    check_dashboard_ip_allowlist(&dash, headers)?;
    if dash.enable_master_password {
        let unlocked = dash.master_password.is_some()
            && has_valid_dashboard_master_password_cookie(state, headers, &dash.id);
        if !unlocked {
            return Err(PlatformError::NotAuthenticated(
                DASHBOARD_MASTER_PASSWORD_REQUIRED.to_string(),
            ));
        }
    }
    Ok(dash)
}

fn parse_optional_json_object(body: &Bytes) -> Result<Map<String, Value>, PlatformError> {
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(Map::new());
    }
    let val: Value = serde_json::from_slice(body)
        .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?;
    match val {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        _ => Err(PlatformError::BadData(
            "Request body must be a JSON object.".to_string(),
        )),
    }
}

fn is_images_by_route_request(body: &Map<String, Value>) -> bool {
    body.get("images").and_then(Value::as_str) == Some("routes")
}

fn dashboard_asset_as_base64_json(dash: &DashboardRecord, key: &str) -> Value {
    let Some(bytes) = dash.assets.get(key) else {
        return Value::Null;
    };
    let file_type = dash
        .asset_file_types
        .get(key)
        .map(String::as_str)
        .unwrap_or("image/png");
    json!({
        "file": BASE64_STANDARD.encode(bytes),
        "fileType": file_type,
    })
}

async fn dashboard_seo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&id_or_domain)),
    )
    .await?;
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
    default_content_type: &'static str,
    require_read_access: bool,
) -> Result<Response, PlatformError> {
    limit_public_dashboard(
        state,
        headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(id_or_domain)),
    )
    .await?;
    let dash = if require_read_access {
        resolve_dashboard_read_access(state, id_or_domain, headers).await?
    } else {
        resolve_accessible_dashboard(state, id_or_domain, headers).await?
    };
    let bytes = dash
        .assets
        .get(key)
        .cloned()
        .ok_or_else(|| PlatformError::NotFound(format!("Dashboard asset {key} not found.")))?;
    let ct = dash
        .asset_file_types
        .get(key)
        .and_then(|s| HeaderValue::from_str(s).ok())
        .unwrap_or_else(|| HeaderValue::from_static(default_content_type));
    Ok((StatusCode::OK, [(header::CONTENT_TYPE, ct)], bytes).into_response())
}

async fn dashboard_favicon(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    dashboard_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "favicon",
        "image/x-icon",
        false,
    )
    .await
}

async fn dashboard_logo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    dashboard_asset_inner(&state, &headers, &id_or_domain, "logo", "image/png", true).await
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
        true,
    )
    .await
}

async fn dashboard_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&id_or_domain)),
    )
    .await?;
    let dash = resolve_dashboard_read_access(&state, &id_or_domain, &headers).await?;
    let public_view_config = sanitize_public_dashboard_view_config(&dash.view_config);
    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let components = build_public_component_summaries(&drawn_view_config);
    let metrics_used = collect_public_dashboard_metrics_used(&drawn_view_config);
    let name = if dash.name.is_empty() {
        "Dashboard"
    } else {
        dash.name.as_str()
    };
    Ok(Json(json!({
        "_id": dash.id,
        "name": name,
        "description": dash.description,
        "pageTitle": dash.page_title,
        "pageDescription": dash.page_description,
        "components": components,
        "metricsUsed": metrics_used,
        "dashboardViewConfig": public_view_config,
    })))
}

async fn dashboard_domain_lookup(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let raw_domain = body.get("domain").and_then(Value::as_str);
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(raw_domain),
    )
    .await?;
    let domain = raw_domain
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
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let req_body = parse_optional_json_object(&body)?;
    let dash = resolve_accessible_dashboard(&state, &dashboard_id, &headers).await?;
    let is_unlocked = !dash.enable_master_password
        || (dash.master_password.is_some()
            && has_valid_dashboard_master_password_cookie(&state, &headers, &dash.id));
    let is_images_by_route = is_images_by_route_request(&req_body);
    let name = if dash.name.is_empty() {
        "Dashboard"
    } else {
        dash.name.as_str()
    };

    let mut out = Map::new();
    out.insert("_id".to_string(), Value::String(dash.id.clone()));
    out.insert("name".to_string(), Value::String(name.to_string()));
    out.insert("isPublicDashboard".to_string(), Value::Bool(dash.is_public));
    out.insert(
        "enableMasterPassword".to_string(),
        Value::Bool(dash.enable_master_password),
    );
    out.insert(
        "requireSignIn".to_string(),
        Value::Bool(dash.require_sign_in),
    );
    out.insert("signedInAs".to_string(), Value::Null);
    out.insert(
        "pageTitle".to_string(),
        Value::String(dash.page_title.clone()),
    );
    out.insert(
        "theme".to_string(),
        Value::String(parse_dashboard_theme(dash.theme.as_deref()).to_string()),
    );
    out.insert(
        "description".to_string(),
        Value::String(if is_unlocked {
            dash.description.clone()
        } else {
            String::new()
        }),
    );
    out.insert(
        "pageDescription".to_string(),
        Value::String(if is_unlocked {
            dash.page_description.clone()
        } else {
            String::new()
        }),
    );

    if is_images_by_route {
        out.insert("faviconFileId".to_string(), json!(dash.favicon_file_id));
        out.insert(
            "logoFileId".to_string(),
            if is_unlocked {
                json!(dash.logo_file_id)
            } else {
                Value::Null
            },
        );
    } else {
        out.insert(
            "faviconFile".to_string(),
            dashboard_asset_as_base64_json(&dash, "favicon"),
        );
        out.insert(
            "logoFile".to_string(),
            if is_unlocked {
                dashboard_asset_as_base64_json(&dash, "logo")
            } else {
                Value::Null
            },
        );
    }

    Ok(Json(Value::Object(out)))
}

async fn dashboard_view_config(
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
    let req_body = parse_optional_json_object(&body)?;
    let dash = resolve_dashboard_read_access(&state, &dashboard_id, &headers).await?;
    let public_view_config = sanitize_public_dashboard_view_config(&dash.view_config);
    let is_images_by_route = is_images_by_route_request(&req_body);
    let name = if dash.name.is_empty() {
        "Dashboard"
    } else {
        dash.name.as_str()
    };

    let mut out = Map::new();
    out.insert("_id".to_string(), Value::String(dash.id.clone()));
    out.insert("name".to_string(), Value::String(name.to_string()));
    out.insert(
        "description".to_string(),
        Value::String(dash.description.clone()),
    );
    out.insert(
        "pageTitle".to_string(),
        Value::String(dash.page_title.clone()),
    );
    out.insert(
        "pageDescription".to_string(),
        Value::String(dash.page_description.clone()),
    );
    out.insert("logoFileId".to_string(), json!(dash.logo_file_id));
    out.insert(
        "darkThemeLogoFileId".to_string(),
        json!(dash.dark_theme_logo_file_id),
    );
    if !is_images_by_route {
        out.insert(
            "logoFile".to_string(),
            dashboard_asset_as_base64_json(&dash, "logo"),
        );
        out.insert(
            "darkThemeLogoFile".to_string(),
            dashboard_asset_as_base64_json(&dash, "dark-theme-logo"),
        );
    }
    out.insert(
        "dashboardViewConfig".to_string(),
        public_view_config.unwrap_or(Value::Null),
    );

    Ok(Json(Value::Object(out)))
}

async fn dashboard_attribute_values(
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
    Ok(Json(json!({ "dashboardId": dash.id, "values": [] })))
}

async fn dashboard_metric_types(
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
    Ok(Json(json!({ "dashboardId": dash.id, "metricTypes": [] })))
}

async fn dashboard_metrics_aggregate(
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
    Ok(Json(json!({ "dashboardId": dash.id, "series": [] })))
}

async fn resolve_public_slo_target_id(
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

async fn dashboard_slo_history_aggregate(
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
    let variables =
        resolve_dashboard_variable_selections(&drawn_view_config, req_body.get("variables"));
    let policy = build_slo_history_policy(widget, &variables, aggregate_by)?;
    let slo_id = resolve_public_slo_target_id(&state, &dash.project_id, &policy.target).await?;

    let mut data_points: Vec<Value> = Vec::new();
    if let Some(ch) = state.store.clickhouse_client() {
        let interval_sql = policy.interval.clickhouse_interval_sql();
        let mut stmt = Statement::from_sql(format!(
            "SELECT toStartOfInterval(bucketStart, {interval_sql}) AS timestamp, avg(val) AS value \
             FROM (SELECT bucketStart, argMax(value, version) AS val FROM "
        ));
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

        match ch
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
        {
            Ok(rows) => {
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
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    dashboard_id = %dash.id,
                    "Failed to query SloHistory from ClickHouse for public dashboard."
                );
            }
        }
    }

    Ok(Json(json!({ "data": data_points })))
}

/// Public-safe PromQL execution on a dashboard: runs ONLY the widget's STORED query
/// identified by `widgetId`, ignoring any caller-supplied query text!
async fn dashboard_promql_query(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::PromQl,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let dash = resolve_dashboard_read_access(&state, &dashboard_id, &headers).await?;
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
            project_id: &dash.project_id,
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
) -> Result<Response, PlatformError> {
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
    let stored = dash.master_password.as_ref().ok_or_else(|| {
        PlatformError::BadData("Master password is not enabled on this dashboard.".to_string())
    })?;
    let supplied = body.get("password").and_then(Value::as_str).unwrap_or("");
    let Some(maybe_upgraded) = verify_and_upgrade_master_password(supplied, stored, &state.config)
    else {
        return Err(PlatformError::NotAuthenticated(
            "Invalid master password.".to_string(),
        ));
    };
    if let Some(upgraded) = maybe_upgraded {
        if let Err(err) = state
            .store
            .update_dashboard_master_password(&dash.id, upgraded)
            .await
        {
            tracing::warn!(
                dashboard_id = %dash.id,
                error = %err,
                "Failed to persist upgraded dashboard master password hash."
            );
        }
    }
    let claims = DashboardMasterPasswordClaims {
        dashboard_id: dash.id.clone(),
        kind: DASHBOARD_MASTER_PASSWORD_COOKIE.to_string(),
        exp: state.config.now().timestamp() + DASHBOARD_MASTER_PASSWORD_COOKIE_MAX_AGE_SECS,
    };
    let token = sign_hs256_jwt(&claims, &state.config.token_signing_key).unwrap_or_default();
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

/// Supported resource types for `POST /api/dashboard/resource-list/:dashboardId/:resourceType`
/// (`PUBLIC_DASHBOARD_RESOURCES` in `DashboardAPI.ts`).
const PUBLIC_DASHBOARD_RESOURCES: &[(&str, &str)] = &[
    ("incident", "Incident"),
    ("alert", "Alert"),
    ("monitor", "Monitor"),
    ("network-site", "NetworkSite"),
    ("host", "Host"),
    ("kubernetes-resource", "KubernetesResource"),
    ("docker-host", "DockerHost"),
    ("docker-container", "DockerContainer"),
    ("podman-host", "PodmanHost"),
    ("podman-container", "PodmanContainer"),
    ("service-level-objective", "ServiceLevelObjective"),
    ("slo", "ServiceLevelObjective"),
    ("slo-list", "ServiceLevelObjective"),
    ("scheduled-maintenance", "ScheduledMaintenance"),
    ("status-page", "StatusPage"),
    ("service", "Service"),
    ("network-device", "NetworkDevice"),
    ("cloud-resource", "CloudResource"),
    ("storage-array-resource", "StorageArrayResource"),
    ("monitors", "Monitor"),
];

fn resolve_public_dashboard_resource_table(resource_type: &str) -> Option<&'static str> {
    PUBLIC_DASHBOARD_RESOURCES
        .iter()
        .find(|(slug, _)| *slug == resource_type)
        .map(|(_, table)| *table)
}

fn pg_public_slo_row_to_json(row: &sqlx::postgres::PgRow) -> Result<Value, sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    let name: String = row.try_get("name")?;
    let target_percentage: f64 = row.try_get("targetPercentage")?;
    let current_sli: Option<f64> = row.try_get("currentSliPercentage")?;
    let remaining_pct: Option<f64> = row.try_get("errorBudgetRemainingPercentage")?;
    let remaining_secs: Option<i32> = row.try_get("errorBudgetRemainingSeconds")?;
    let burn_rate: Option<f64> = row.try_get("currentBurnRate")?;
    let slo_status: String = row.try_get("sloStatus")?;
    let sli_type: String = row.try_get("sliType")?;
    let remaining_events: Option<f64> = row.try_get("errorBudgetRemainingEvents")?;
    Ok(json!({
        "_id": id.to_string(),
        "name": name,
        "targetPercentage": target_percentage,
        "currentSliPercentage": current_sli,
        "errorBudgetRemainingPercentage": remaining_pct,
        "errorBudgetRemainingSeconds": remaining_secs,
        "currentBurnRate": burn_rate,
        "sloStatus": slo_status,
        "sliType": sli_type,
        "errorBudgetRemainingEvents": remaining_events,
    }))
}

const PUBLIC_SLO_SELECT_SQL: &str = r#"
    SELECT "_id",
           "name",
           "targetPercentage"::float8 AS "targetPercentage",
           "currentSliPercentage"::float8 AS "currentSliPercentage",
           "errorBudgetRemainingPercentage"::float8 AS "errorBudgetRemainingPercentage",
           "errorBudgetRemainingSeconds",
           "currentBurnRate"::float8 AS "currentBurnRate",
           "sloStatus",
           "sliType",
           "errorBudgetRemainingEvents"::float8 AS "errorBudgetRemainingEvents"
    FROM "ServiceLevelObjective"
"#;

async fn serve_public_slo_resource_list(
    state: &PlatformDomainState,
    dash: &DashboardRecord,
    resource_type: &str,
    req_body: &Map<String, Value>,
) -> Result<Json<Value>, PlatformError> {
    let drawn_view_config = get_drawn_view_config(&dash.view_config);

    if resource_type == "slo-list" {
        let _widget = select_public_resource_widget(
            &drawn_view_config,
            &["SloList"],
            req_body.get("componentId"),
        )?;
        let mut rows: Vec<Value> = Vec::new();
        if let (Some(pool), Ok(project_uuid)) =
            (state.store.pg_pool(), Uuid::parse_str(&dash.project_id))
        {
            let sql = format!(
                r#"{PUBLIC_SLO_SELECT_SQL}
                   WHERE "projectId" = $1
                     AND COALESCE("isArchived", FALSE) = FALSE
                     AND "deletedAt" IS NULL
                   ORDER BY "name" ASC
                   LIMIT 100"#
            );
            let pg_rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project_uuid)
                .fetch_all(pool)
                .await
                .map_err(|err| {
                    tracing::warn!(error = %err, "Failed to query public SLO list.");
                    PlatformError::ServiceUnavailable {
                        message:
                            "OneUptime could not reach its database. Please try again in a moment."
                                .to_string(),
                        retry_after_secs: None,
                    }
                })?;
            for row in &pg_rows {
                if let Ok(obj) = pg_public_slo_row_to_json(row) {
                    rows.push(obj);
                }
            }
        } else {
            let slos = state.store.list_slos(&dash.project_id).await?;
            rows = slos
                .iter()
                .take(100)
                .map(format_public_slo_record)
                .collect();
        }
        let count = rows.len();
        return Ok(Json(json!({ "data": rows, "count": count })));
    }

    let widget =
        select_public_resource_widget(&drawn_view_config, &["Slo"], req_body.get("componentId"))?;
    let variables =
        resolve_dashboard_variable_selections(&drawn_view_config, req_body.get("variables"));
    let slo_cfg = read_slo_widget_config(widget, &variables)?;

    let mut rows: Vec<Value> = Vec::new();
    if let (Some(pool), Ok(project_uuid)) =
        (state.store.pg_pool(), Uuid::parse_str(&dash.project_id))
    {
        match slo_cfg.target {
            SloWidgetTarget::Pinned(slo_uuid) => {
                let sql = format!(
                    r#"{PUBLIC_SLO_SELECT_SQL}
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                       LIMIT 1"#
                );
                let found = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(slo_uuid)
                    .bind(project_uuid)
                    .fetch_optional(pool)
                    .await
                    .map_err(|err| {
                        tracing::warn!(error = %err, "Failed to query pinned public SLO.");
                        PlatformError::ServiceUnavailable {
                            message: "OneUptime could not reach its database. Please try again in a moment."
                                .to_string(),
                            retry_after_secs: None,
                        }
                    })?;
                if let Some(row) = found {
                    if let Ok(obj) = pg_public_slo_row_to_json(&row) {
                        rows.push(obj);
                    }
                }
            }
            SloWidgetTarget::Selected(slo_name) => {
                let sql = format!(
                    r#"{PUBLIC_SLO_SELECT_SQL}
                       WHERE "projectId" = $1
                         AND "name" = $2
                         AND COALESCE("isArchived", FALSE) = FALSE
                         AND "deletedAt" IS NULL
                       LIMIT 2"#
                );
                let found = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(project_uuid)
                    .bind(&slo_name)
                    .fetch_all(pool)
                    .await
                    .map_err(|err| {
                        tracing::warn!(error = %err, "Failed to query selected public SLO.");
                        PlatformError::ServiceUnavailable {
                            message: "OneUptime could not reach its database. Please try again in a moment."
                                .to_string(),
                            retry_after_secs: None,
                        }
                    })?;
                if found.len() > 1 {
                    return Err(PlatformError::BadData(
                        "More than one Service Level Objective has this name.".to_string(),
                    ));
                }
                if let Some(row) = found.first() {
                    if let Ok(obj) = pg_public_slo_row_to_json(row) {
                        rows.push(obj);
                    }
                }
            }
        }
    } else {
        match slo_cfg.target {
            SloWidgetTarget::Pinned(slo_uuid) => {
                let slo_id_str = slo_uuid.to_string();
                if let Some(slo) = state.store.get_slo(&dash.project_id, &slo_id_str).await? {
                    rows.push(format_public_slo_record(&slo));
                }
            }
            SloWidgetTarget::Selected(slo_name) => {
                let matches: Vec<_> = state
                    .store
                    .list_slos(&dash.project_id)
                    .await?
                    .into_iter()
                    .filter(|s| s.name == slo_name)
                    .collect();
                if matches.len() > 1 {
                    return Err(PlatformError::BadData(
                        "More than one Service Level Objective has this name.".to_string(),
                    ));
                }
                if let Some(slo) = matches.first() {
                    rows.push(format_public_slo_record(slo));
                }
            }
        }
    }

    let count = rows.len();
    Ok(Json(json!({
        "data": rows,
        "count": count,
    })))
}

async fn dashboard_resource_list(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((dashboard_id, resource_type)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    let Some(table_name) = resolve_public_dashboard_resource_table(&resource_type) else {
        return Err(PlatformError::BadData(format!(
            "Unsupported dashboard resource type: {resource_type}"
        )));
    };
    let dash = resolve_dashboard_read_access(&state, &dashboard_id, &headers).await?;
    let req_body = parse_optional_json_object(&body)?;

    if table_name == "ServiceLevelObjective" {
        return serve_public_slo_resource_list(&state, &dash, &resource_type, &req_body).await;
    }

    let mut rows: Vec<Value> = Vec::new();
    let mut total_count: i64 = 0;

    if let (Some(pool), Ok(project_uuid)) =
        (state.store.pg_pool(), Uuid::parse_str(&dash.project_id))
    {
        let count_sql = format!(
            r#"SELECT COUNT(*)::bigint FROM "{table_name}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
        );
        total_count = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql.as_str()))
            .bind(project_uuid)
            .fetch_one(pool)
            .await
            .unwrap_or(0);

        let rows_sql = format!(
            r#"SELECT row_to_json(t)::jsonb
               FROM (
                   SELECT "_id", "projectId", "createdAt", "updatedAt"
                   FROM "{table_name}"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT 100
               ) t"#
        );
        rows = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(rows_sql.as_str()))
            .bind(project_uuid)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
    } else if table_name == "ScheduledMaintenance" {
        let items = state
            .store
            .list_scheduled_maintenances(&dash.project_id)
            .await?;
        total_count = items.len() as i64;
        rows = items
            .into_iter()
            .take(100)
            .map(|m| json!({ "_id": m.id, "title": m.title, "projectId": m.project_id }))
            .collect();
    }

    Ok(Json(json!({
        "dashboardId": dash.id,
        "resourceType": resource_type,
        "data": rows,
        "count": total_count,
        "items": rows,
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

const HOME_ATTENTION_LIST_LIMIT: usize = 5;
const HOME_OVERVIEW_SIGNAL_GRACE_MS: u64 = 250;
const HOME_OVERVIEW_PARTS: &[&str] = &[
    "activeIncidents",
    "activeAlerts",
    "notOperationalMonitors",
    "ongoingMaintenance",
    "slosNeedingAttention",
];
const HOME_OVERVIEW_TOTALS: &[&str] = &["totalMonitors", "totalSlos"];
const HOME_OVERVIEW_SIGNALS: &[&str] = &[
    "openSecurityCases",
    "pendingSecurityApprovals",
    "openDataSecurityIssues",
    "openDataObservabilityIssues",
    "unresolvedExceptions",
    "newAiInsights",
];

fn read_home_overview_string_list(
    obj: &Map<String, Value>,
    field: &str,
    allowed: &[&str],
) -> Result<Vec<String>, PlatformError> {
    let Some(raw) = obj.get(field) else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = raw.as_array() else {
        return Err(PlatformError::BadData(format!("{field} must be an array.")));
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(name) = entry.as_str() else {
            return Err(PlatformError::BadData(format!(
                "Invalid {field} entry: must be a string."
            )));
        };
        if !allowed.contains(&name) {
            return Err(PlatformError::BadData(format!(
                "Unknown home overview {field} key: {name}"
            )));
        }
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

async fn query_home_overview_table_part(
    pool: &sqlx::PgPool,
    table_name: &str,
    project_uuid: Uuid,
    extra_where: &str,
) -> (Vec<Value>, i64) {
    let count_sql = format!(
        r#"SELECT COUNT(*)::bigint FROM "{table_name}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL {extra_where}"#
    );
    let count = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql.as_str()))
        .bind(project_uuid)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
    let list_sql = format!(
        r#"SELECT row_to_json(t)::jsonb FROM (
               SELECT "_id", "projectId", "createdAt"
               FROM "{table_name}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL {extra_where}
               ORDER BY "createdAt" DESC
               LIMIT {HOME_ATTENTION_LIST_LIMIT}
           ) t"#
    );
    let items = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(list_sql.as_str()))
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    (items, count)
}

async fn dashboard_home_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;

    let parsed: Option<Map<String, Value>> = if body.iter().all(|b| b.is_ascii_whitespace()) {
        None
    } else {
        let val: Value = serde_json::from_slice(&body)
            .map_err(|_| PlatformError::BadData("Invalid JSON request body.".to_string()))?;
        let obj = val.as_object().ok_or_else(|| {
            PlatformError::BadData("Request body must be a JSON object.".to_string())
        })?;
        Some(obj.clone())
    };

    let Some(req_obj) = parsed.filter(|m| {
        m.contains_key("parts") || m.contains_key("totals") || m.contains_key("signals")
    }) else {
        let slos = state.store.list_slos(&project_id).await?;
        let security_cases = state.store.list_security_cases(&project_id).await?;
        return Ok(Json(json!({
            "projectId": project_id,
            "sloCount": slos.len(),
            "securityCaseCount": security_cases.len(),
            "summary": "ok",
        })));
    };

    let parts = read_home_overview_string_list(&req_obj, "parts", HOME_OVERVIEW_PARTS)?;
    let totals = read_home_overview_string_list(&req_obj, "totals", HOME_OVERVIEW_TOTALS)?;
    let signals = read_home_overview_string_list(&req_obj, "signals", HOME_OVERVIEW_SIGNALS)?;

    let mut out = Map::new();
    let pool_and_pid = state
        .store
        .pg_pool()
        .and_then(|p| Uuid::parse_str(&project_id).ok().map(|pid| (p, pid)));

    for part in parts {
        let (items, count) = match part.as_str() {
            "activeIncidents" => match pool_and_pid {
                Some((pool, pid)) => {
                    query_home_overview_table_part(
                        pool,
                        "Incident",
                        pid,
                        r#"AND COALESCE("currentIncidentStateId", '00000000-0000-0000-0000-000000000000'::uuid) NOT IN (
                               SELECT "_id" FROM "IncidentState"
                               WHERE "projectId" = $1 AND "isResolvedState" = TRUE AND "deletedAt" IS NULL
                           )"#,
                    )
                    .await
                }
                None => (Vec::new(), 0),
            },
            "activeAlerts" => match pool_and_pid {
                Some((pool, pid)) => {
                    query_home_overview_table_part(
                        pool,
                        "Alert",
                        pid,
                        r#"AND COALESCE("currentAlertStateId", '00000000-0000-0000-0000-000000000000'::uuid) NOT IN (
                               SELECT "_id" FROM "AlertState"
                               WHERE "projectId" = $1 AND "isResolvedState" = TRUE AND "deletedAt" IS NULL
                           )"#,
                    )
                    .await
                }
                None => (Vec::new(), 0),
            },
            "notOperationalMonitors" => match pool_and_pid {
                Some((pool, pid)) => {
                    query_home_overview_table_part(
                        pool,
                        "Monitor",
                        pid,
                        r#"AND COALESCE("isArchived", FALSE) = FALSE
                           AND COALESCE("disableActiveMonitoring", FALSE) = FALSE
                           AND COALESCE("currentMonitorStatusId", '00000000-0000-0000-0000-000000000000'::uuid) NOT IN (
                               SELECT "_id" FROM "MonitorStatus"
                               WHERE "projectId" = $1 AND "isOperationalState" = TRUE AND "deletedAt" IS NULL
                           )"#,
                    )
                    .await
                }
                None => (Vec::new(), 0),
            },
            "ongoingMaintenance" => {
                let items = state.store.list_scheduled_maintenances(&project_id).await?;
                let count = items.len() as i64;
                let list: Vec<Value> = items
                    .into_iter()
                    .take(HOME_ATTENTION_LIST_LIMIT)
                    .map(|m| json!({ "_id": m.id, "title": m.title }))
                    .collect();
                (list, count)
            }
            "slosNeedingAttention" => {
                let slos = state.store.list_slos(&project_id).await?;
                let matching: Vec<_> = slos
                    .into_iter()
                    .filter(|s| {
                        matches!(
                            s.status,
                            SloStatus::AtRisk | SloStatus::BudgetExhausted | SloStatus::Misconfigured
                        )
                    })
                    .collect();
                let count = matching.len() as i64;
                let items: Vec<Value> = matching
                    .into_iter()
                    .take(HOME_ATTENTION_LIST_LIMIT)
                    .map(|s| json!({ "_id": s.id, "name": s.name, "status": s.status }))
                    .collect();
                (items, count)
            }
            _ => (Vec::new(), 0),
        };
        out.insert(part, json!({ "items": items, "count": count }));
    }

    for total in totals {
        let count: i64 = match total.as_str() {
            "totalMonitors" => match pool_and_pid {
                Some((pool, pid)) => sqlx::query_scalar::<_, i64>(
                    r#"SELECT COUNT(*)::bigint FROM "Monitor"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE"#,
                )
                .bind(pid)
                .fetch_one(pool)
                .await
                .unwrap_or(0),
                None => 0,
            },
            "totalSlos" => state.store.list_slos(&project_id).await?.len() as i64,
            _ => 0,
        };
        out.insert(total, json!(count));
    }

    for signal in signals {
        let fut = async {
            match signal.as_str() {
                "openSecurityCases" => {
                    let cases = state
                        .store
                        .list_security_cases(&project_id)
                        .await
                        .unwrap_or_default();
                    let count = cases.len() as i64;
                    let items: Vec<Value> = cases
                        .into_iter()
                        .take(HOME_ATTENTION_LIST_LIMIT)
                        .map(|c| json!({ "_id": c.id, "title": c.title }))
                        .collect();
                    json!({ "items": items, "count": count })
                }
                _ => json!({ "items": [], "count": 0 }),
            }
        };
        let val =
            match tokio::time::timeout(Duration::from_millis(HOME_OVERVIEW_SIGNAL_GRACE_MS), fut)
                .await
            {
                Ok(v) => v,
                Err(_) => json!({ "late": true }),
            };
        out.insert(signal, val);
    }

    Ok(Json(Value::Object(out)))
}

// ============================================================================
// VideoCall OAuth Handlers (Zoom / Google Meet / MS Teams)
// ============================================================================

async fn mattermost_auth_user(
    State(state): State<Arc<PlatformDomainState>>,
    headers: axum::http::HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    oauth_state::handle_mattermost_auth_user(&state, &headers, &query).await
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
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, PlatformError> {
    if let Some(live) = state.oauth_provider.as_video_call_oauth() {
        return video_call_oauth::handle_authorize_url(&state, live, &headers, &provider, &query)
            .await;
    }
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
        "authorizationUrl": url,
    }))
    .into_response())
}

async fn video_call_oauth_callback(
    State(state): State<Arc<PlatformDomainState>>,
    req_headers: HeaderMap,
    Path(provider): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, PlatformError> {
    if let Some(live) = state.oauth_provider.as_video_call_oauth() {
        return video_call_oauth::handle_callback(&state, live, &req_headers, &provider, &query)
            .await;
    }
    let valid_provider = validate_video_provider(&provider)?;
    let code = query.get("code").map(String::as_str).unwrap_or("");
    let state_token = query.get("state").map(String::as_str);
    let result = state
        .oauth_provider
        .handle_callback(valid_provider, code, state_token)
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(result).into_response())
}

async fn video_call_zoom_events(
    State(state): State<Arc<PlatformDomainState>>,
    req_headers: HeaderMap,
    raw_body: Bytes,
) -> Result<Response, PlatformError> {
    if let Some(live) = state.oauth_provider.as_video_call_oauth() {
        return video_call_oauth::handle_zoom_events(&state, live, &req_headers, raw_body).await;
    }
    let payload: Value = serde_json::from_slice(&raw_body)
        .map_err(|err| PlatformError::BadData(format!("Invalid JSON payload: {err}")))?;
    let result = state
        .oauth_provider
        .handle_webhook_event("zoom", &payload)
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(result).into_response())
}

// ============================================================================
// Routes Not Served Yet: Node's Refusals of the Caller, Then This Server's
// ============================================================================

/// The words `DashboardAPI` refuses a converter without the role with.
const CONVERT_QUERY_REFUSED: &str =
    "Converting a query with OneUptime AI takes a role that can create dashboards.";

/// `DashboardAPI`'s `/import/convert-query-with-ai`.
static CONVERT_QUERY_WITH_AI: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::Dashboards),
        Check::Member,
        Check::CanCreate("Dashboard", CONVERT_QUERY_REFUSED),
    ],
    "Converting a query with OneUptime AI is not served by this OneUptime server yet.",
);

/// What the Mattermost routes are refused with here.
pub const MATTERMOST_NOT_SERVED: &str = "Mattermost is not served by this OneUptime server yet.";

/// `WorkspaceOAuthState.MANAGE_CONNECTION_PERMISSIONS`.
const MANAGE_CONNECTION_PERMISSIONS: &[&str] = &["ProjectOwner", "ProjectAdmin", "ProjectMember"];

/// `MattermostAPI`'s `CONNECT_PERMISSION_MESSAGE`.
const MATTERMOST_CONNECT_REFUSED: &str = "You do not have permission to connect this project to Mattermost. Ask a Project Admin to connect it.";

/// `MattermostAPI`'s `DEFAULT_TEAM_PERMISSION_MESSAGE`.
const MATTERMOST_DEFAULT_TEAM_REFUSED: &str = "You do not have permission to change this project's Mattermost settings. Ask a Project Admin to change the default team.";

/// `TestSendAccess`'s `TEST_NOTIFICATION_PERMISSION_MESSAGE`.
const TEST_NOTIFICATION_REFUSED: &str =
    "You do not have permission to send test notifications in this project.";

/// `/mattermost/teams` and `/mattermost/connect`.
static MATTERMOST_CONNECTING: Unserved = Unserved::sent(
    &[
        Check::Member,
        Check::Permitted(
            Permissions::Listed(MANAGE_CONNECTION_PERMISSIONS),
            MATTERMOST_CONNECT_REFUSED,
        ),
    ],
    MATTERMOST_NOT_SERVED,
);

/// `/mattermost/default-team`.
static MATTERMOST_DEFAULT_TEAM: Unserved = Unserved::sent(
    &[
        Check::Member,
        Check::Permitted(
            Permissions::Listed(MANAGE_CONNECTION_PERMISSIONS),
            MATTERMOST_DEFAULT_TEAM_REFUSED,
        ),
    ],
    MATTERMOST_NOT_SERVED,
);

/// The routes any member of the project may call, which then read the
/// project's connection: `/connected-teams`, `/channels`,
/// `/account-suggestion` and `/sign-in-link`.
static MATTERMOST_OF_A_MEMBER: Unserved = Unserved::sent(&[Check::Member], MATTERMOST_NOT_SERVED);

/// `/mattermost/channels/test` (`TestSendAccess.assertMaySendTest`:
/// member, writable credential, `WorkspaceNotificationRule` Growth plan,
/// create permission).
static MATTERMOST_TEST_SEND: Unserved = Unserved::sent(
    &[
        Check::Member,
        Check::CanWrite,
        Check::OnPlan(PlanType::Growth),
        Check::CanCreate("WorkspaceNotificationRule", TEST_NOTIFICATION_REFUSED),
    ],
    MATTERMOST_NOT_SERVED,
);

/// `/mattermost/interactive`: a press of a button in Mattermost.
static MATTERMOST_PRESS: Unserved = Unserved {
    checks: &[],
    refusal: MATTERMOST_NOT_SERVED,
    envelope: Envelope::MattermostPress,
};

/// `/mattermost/dialog`: a dialog submitted in Mattermost.
static MATTERMOST_DIALOG: Unserved = Unserved {
    checks: &[],
    refusal: MATTERMOST_NOT_SERVED,
    envelope: Envelope::MattermostDialog,
};

/// `VideoCallConnectionAPI`'s `/test`: whoever may create or update a
/// connection (`assertCanTest`).
static VIDEO_CALL_CONNECTION_TEST: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Member,
        Check::Permitted(
            Permissions::Listed(&[
                "ProjectOwner",
                "ProjectAdmin",
                "SettingsAdmin",
                "CreateVideoCallConnection",
                "EditVideoCallConnection",
            ]),
            "Project Owners, Project Admins and Settings Admins can test video call connections.",
        ),
    ],
    "Testing a video call connection is not served by this OneUptime server yet.",
);

/// `VideoCallConnectionAPI`'s `/zoom-transcript-reconnect`: whoever may
/// read a connection's settings (`getSetupReadPermissions`).
static ZOOM_TRANSCRIPT_RECONNECT: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Member,
        Check::Permitted(
            Permissions::Listed(&[
                "ProjectOwner",
                "ProjectAdmin",
                "SettingsAdmin",
                "SettingsMember",
                "SettingsViewer",
                "ReadVideoCallConnection",
            ]),
            "Only people who can read the project's settings can see which video call connections to reconnect.",
        ),
    ],
    "Finding the Zoom connections to reconnect is not served by this OneUptime server yet.",
);

/// Who may read inventory items and their relationships, as both models
/// declare it.
const INVENTORY_READERS: &[(&str, &str)] = &[
    ("ProjectOwner", "Project Owner"),
    ("ProjectAdmin", "Project Admin"),
    ("ProjectMember", "Project Member"),
    ("Viewer", "Viewer"),
    ("TelemetryAdmin", "Telemetry Admin"),
    ("TelemetryMember", "Telemetry Member"),
    ("TelemetryViewer", "Telemetry Viewer"),
    ("ReadTelemetryService", "Read Inventory Item"),
    ("InventoryAdmin", "Inventory Admin"),
    ("InventoryViewer", "Inventory Viewer"),
];

/// `authorizeTopologyRead`'s read of the project's inventory items.
pub static INVENTORY_ITEM_READ: TableRead = TableRead {
    table: "InventoryItem",
    columns: &[],
    singular_name: "Inventory Item",
    records: "inventory items",
    permissions: INVENTORY_READERS,
};

/// `authorizeTopologyRead`'s read of the relationships between them.
pub static INVENTORY_ITEM_RELATIONSHIP_READ: TableRead = TableRead {
    table: "InventoryItemRelationship",
    columns: &[],
    singular_name: "Inventory Item Relationship",
    records: "inventory item relationships",
    permissions: INVENTORY_READERS,
};

/// What the trace routes refuse a caller who may not read traces with.
const TRACES_REFUSED: &str = "You do not have permission to read traces for this project.";

/// `/telemetry/service-dependency-timeseries`.
static SERVICE_DEPENDENCY_TIMESERIES: Unserved = Unserved::thrown(
    &[
        Check::Credentials,
        Check::ProjectInRequest,
        Check::Holds(
            Holding::ModelRead(Model::Analytics("SpanItemV3")),
            TRACES_REFUSED,
        ),
    ],
    "Service dependency charts are not served by this OneUptime server yet.",
);

/// The read of the project's services' names that
/// `/telemetry/service-operational-status` makes. `Service` declares some
/// of its readers twice, and Node's refusal names them as declared.
pub static SERVICE_NAMES_READ: TableRead = TableRead {
    table: "Service",
    columns: &["_id", "name"],
    singular_name: "Service",
    records: "services",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        ("ReadService", "Read Service"),
        ("ServiceAdmin", "Service Admin"),
        ("ServiceMember", "Service Member"),
        ("ServiceViewer", "Service Viewer"),
    ],
};

/// `/telemetry/service-operational-status`: it asks for the project alone,
/// and reads the project's services with the caller's props, which is
/// what refuses a caller who may not read them.
static SERVICE_OPERATIONAL_STATUS: Unserved = Unserved::thrown(
    &[Check::ProjectInRequest, Check::Reads(&SERVICE_NAMES_READ)],
    "Service operational status is not served by this OneUptime server yet.",
);

/// `/receiving-gaps`.
static RECEIVING_GAPS: Unserved = Unserved::thrown(
    &[
        Check::Credentials,
        Check::ProjectInRequest,
        Check::Holds(
            Holding::ModelRead(Model::Analytics("MetricItemV3")),
            "You do not have permission to read metrics for this project.",
        ),
    ],
    "Receiving gaps are not served by this OneUptime server yet.",
);

/// `/rule-run/:ruleType/:ruleId/run`: enforces product switch, tenant scope,
/// `RuleRunType` validation, and `RuleRunPermission.assertCanRun` per rule type.
static RULE_RUN: Unserved = Unserved::thrown(
    &[
        Check::RuleTableProductOn,
        Check::TenantScoped,
        Check::RuleRunPermission,
    ],
    "Running a rule is not served by this OneUptime server yet.",
);
