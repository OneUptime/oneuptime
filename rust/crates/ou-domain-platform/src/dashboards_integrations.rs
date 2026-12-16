//! Wave 6 & 5.9: `DashboardAPI`, `DashboardHeaderCountsAPI`, `DashboardHomeOverviewAPI`,
//! `PublicDashboard` (`/llms.txt` + 404/`noindex` for missing/archived/private),
//! `MattermostAPI`, `VideoCallConnectionAPI`, `VideoCallOAuthAPI` (Zoom, Google Meet,
//! Microsoft Teams), and `TopologyAPI` & telemetry dependency/status/receiving-gaps/rule-run routes.

use crate::file_response::cached_image_response;
use crate::oauth_state;
use crate::public_dashboard::{
    build_public_component_summaries, build_slo_history_policy,
    collect_dashboard_variable_attribute_keys, collect_public_dashboard_metrics_used,
    extract_drawn_data_source_widgets, format_public_slo_record, get_drawn_view_config,
    interpolate_dashboard_promql_variables, parse_dashboard_theme, read_slo_widget_config,
    resolve_dashboard_variable_selections, sanitize_public_dashboard_view_config,
    select_public_resource_widget, SloWidgetTarget,
};
use crate::request_transport::is_https_request;
use crate::state::{
    verify_and_upgrade_master_password, CallerPrincipal, DashboardRecord, DataSourceQueryRequest,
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
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_base_api::wire_response::encode_row_for_wire;
use ou_base_api::{
    extract_cookie_value, AuthResolver, PgAuthResolver, PgAuthSettings, SsoCheckStatus,
};
use ou_crypto::{sign_hs256_jwt, verify_hs256_jwt};
use ou_db_ch::{parse_datetime_value, wire_value_to_f64, ChParamType, QuerySettings, Statement};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{
    find_table, DbError, FindBy, InteractionProps, PgRow, PgService, PgServiceConfig, PlanType,
    RbacEngine, SqlxPgExecutor, UserTenantAccessPermission, UserType,
};
use ou_model_hooks::state_order;
use ou_security::{PublicDashboardRateLimit, PublicDashboardRateLimitBucket};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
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
/// `CookieName.DashboardPrivateUserToken` prefix.
const DASHBOARD_PRIVATE_USER_TOKEN_COOKIE_PREFIX: &str = "dashboard-private-user-token-";
/// `JsonWebTokenPurpose.DashboardPrivateUserSession`.
const DASHBOARD_PRIVATE_USER_SESSION_PURPOSE: &str = "dashboard-private-user-session";
/// `DASHBOARD_MASTER_PASSWORD_COOKIE_MAX_AGE_IN_DAYS` (7), in seconds.
const DASHBOARD_MASTER_PASSWORD_COOKIE_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;
/// `DASHBOARD_MASTER_PASSWORD_REQUIRED_MESSAGE`.
const DASHBOARD_MASTER_PASSWORD_REQUIRED: &str = "Master password required";
/// `DASHBOARD_SIGN_IN_REQUIRED_MESSAGE`.
const DASHBOARD_SIGN_IN_REQUIRED: &str = "Sign in to view this dashboard.";
/// `PUBLIC_DASHBOARD_NOT_AVAILABLE_MESSAGE`.
const PUBLIC_DASHBOARD_NOT_AVAILABLE: &str = "This dashboard is not available.";
/// Public image `Cache-Control` (`DASHBOARD_IMAGE_MAX_AGE_SECONDS = 300`).
const PUBLIC_DASHBOARD_IMAGE_CACHE_CONTROL: &str = "public, max-age=300";
/// Private image `Cache-Control` for password/sign-in/project-scoped dashboards.
const PRIVATE_DASHBOARD_IMAGE_CACHE_CONTROL: &str = "private, max-age=300";

/// Checks for a verified live `DashboardPrivateUserSession` cookie on `headers`
/// and returns the signed-in private user's email when valid.
async fn find_signed_in_dashboard_private_user_email(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    dashboard_id: &str,
) -> Result<Option<String>, PlatformError> {
    let cookie_name = format!("{DASHBOARD_PRIVATE_USER_TOKEN_COOKIE_PREFIX}{dashboard_id}");
    let Some(token) = extract_cookie_value(headers, &cookie_name) else {
        return Ok(None);
    };
    let Ok(claims) = verify_hs256_jwt::<Value>(&token, &state.config.token_signing_key) else {
        return Ok(None);
    };
    if claims.get("purpose").and_then(Value::as_str) != Some(DASHBOARD_PRIVATE_USER_SESSION_PURPOSE)
    {
        return Ok(None);
    }
    let now = state.config.now();
    let Some(exp) = claims.get("exp").and_then(Value::as_i64) else {
        return Ok(None);
    };
    if exp <= now.timestamp() {
        return Ok(None);
    }
    let (Some(claim_dash_id), Some(user_id), Some(session_id)) = (
        claims.get("dashboardId").and_then(Value::as_str),
        claims.get("userId").and_then(Value::as_str),
        claims.get("sessionId").and_then(Value::as_str),
    ) else {
        return Ok(None);
    };
    if !claim_dash_id.eq_ignore_ascii_case(dashboard_id) {
        return Ok(None);
    }
    let (Ok(dash_uuid), Ok(user_uuid), Ok(session_uuid)) = (
        Uuid::parse_str(claim_dash_id),
        Uuid::parse_str(user_id),
        Uuid::parse_str(session_id),
    ) else {
        return Ok(None);
    };
    if let Some(pool) = state.store.pg_pool() {
        let email: Option<String> = sqlx::query_scalar(
            r#"SELECT LOWER(TRIM(u."email"))
               FROM "DashboardPrivateUserSession" s
               INNER JOIN "DashboardPrivateUser" u
                 ON u."_id" = s."dashboardPrivateUserId" AND u."deletedAt" IS NULL
               WHERE s."_id" = $1
                 AND s."dashboardId" = $2
                 AND s."dashboardPrivateUserId" = $3
                 AND s."deletedAt" IS NULL
                 AND COALESCE(s."isRevoked", FALSE) = FALSE
                 AND s."refreshTokenExpiresAt" > $4
               LIMIT 1"#,
        )
        .bind(session_uuid)
        .bind(dash_uuid)
        .bind(user_uuid)
        .bind(now)
        .fetch_optional(pool)
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?;
        return Ok(email);
    }
    Ok(claims
        .get("email")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty()))
}

fn is_dashboard_open_to_everyone(dash: &DashboardRecord) -> bool {
    dash.is_public
        && !dash.is_archived
        && dash.ip_whitelist.is_empty()
        && !dash.require_sign_in
        && !(dash.enable_master_password && dash.master_password.is_some())
}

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
    if dash.require_sign_in {
        let signed_in =
            find_signed_in_dashboard_private_user_email(state, headers, &dash.id).await?;
        if signed_in.is_none() {
            return Err(PlatformError::NotAuthenticated(
                DASHBOARD_SIGN_IN_REQUIRED.to_string(),
            ));
        }
        return Ok(dash);
    }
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
    let title = if !dash.page_title.trim().is_empty() {
        dash.page_title.as_str()
    } else if !dash.name.trim().is_empty() {
        dash.name.as_str()
    } else {
        "Dashboard"
    };
    let description = if !dash.page_description.trim().is_empty() {
        dash.page_description.as_str()
    } else {
        dash.description.as_str()
    };
    Ok(Json(json!({
        "_id": dash.id,
        "id": dash.id,
        "title": title,
        "description": description,
        "theme": parse_dashboard_theme(dash.theme.as_deref()),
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
    let cache_control = if is_dashboard_open_to_everyone(&dash) {
        PUBLIC_DASHBOARD_IMAGE_CACHE_CONTROL
    } else {
        PRIVATE_DASHBOARD_IMAGE_CACHE_CONTROL
    };
    Ok(cached_image_response(
        bytes,
        dash.asset_file_types.get(key).map(String::as_str),
        default_content_type,
        cache_control,
        headers,
    ))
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
    let signed_in_as = if dash.require_sign_in {
        find_signed_in_dashboard_private_user_email(&state, &headers, &dash.id).await?
    } else {
        None
    };
    let is_unlocked = if dash.require_sign_in {
        signed_in_as.is_some()
    } else {
        !dash.enable_master_password
            || (dash.master_password.is_some()
                && has_valid_dashboard_master_password_cookie(&state, &headers, &dash.id))
    };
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
        Value::Bool(dash.enable_master_password && !dash.require_sign_in),
    );
    out.insert(
        "requireSignIn".to_string(),
        Value::Bool(dash.require_sign_in),
    );
    out.insert(
        "signedInAs".to_string(),
        match signed_in_as {
            Some(email) => Value::String(email),
            None => Value::Null,
        },
    );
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

fn telemetry_type_table_and_ts_col(raw: Option<&str>) -> (&'static str, &'static str) {
    match raw.map(str::trim) {
        Some("Log") | Some("Logs") => ("LogItemV3", "time"),
        Some("Trace") | Some("Span") | Some("Spans") => ("SpanItemV3", "startTime"),
        Some("Exception") | Some("Exceptions") => ("ExceptionItemV3", "time"),
        Some("Profile") | Some("Profiles") => ("ProfileItemV3", "startTime"),
        _ => ("MetricItemV3", "time"),
    }
}

async fn dashboard_attribute_values(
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

    let mut values: Vec<String> = Vec::new();
    if let Some(ch) = state.store.clickhouse_client() {
        let (table, ts_col) =
            telemetry_type_table_and_ts_col(req_body.get("telemetryType").and_then(Value::as_str));
        let since = state.config.now() - chrono::Duration::days(30);
        let mut stmt = Statement::from_sql("SELECT DISTINCT attributes[");
        stmt.push_param(ChParamType::String, attribute_key.to_string());
        stmt.push_sql("] AS val FROM ");
        stmt.push_identifier(ch.database());
        stmt.push_sql(".");
        stmt.push_identifier(table);
        stmt.push_sql(" WHERE projectId = ");
        stmt.push_param(ChParamType::String, dash.project_id.clone());
        stmt.push_sql(" AND ");
        stmt.push_identifier(ts_col);
        stmt.push_sql(" >= ");
        stmt.push_param(
            ChParamType::DateTime,
            since.format("%Y-%m-%d %H:%M:%S").to_string(),
        );
        stmt.push_sql(" AND mapContains(attributes, ");
        stmt.push_param(ChParamType::String, attribute_key.to_string());
        stmt.push_sql(") ORDER BY val ASC LIMIT 500");

        match ch
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
        {
            Ok(rows) => {
                for row in rows {
                    if let Some(v) = row
                        .get("val")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        values.push(v.to_string());
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    dashboard_id = %dash.id,
                    attribute_key = %attribute_key,
                    "Failed to query ClickHouse attribute values for public dashboard."
                );
            }
        }
    }

    Ok(Json(json!({ "values": values })))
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
    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let allowed_names = collect_public_dashboard_metrics_used(&drawn_view_config);
    if allowed_names.is_empty() {
        return Ok(Json(json!({ "metricTypes": [] })));
    }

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
        .bind(&allowed_names)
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

fn parse_metric_aggregation_fn(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("Sum") | Some("sum") => "sum(value)",
        Some("Min") | Some("min") => "min(value)",
        Some("Max") | Some("max") => "max(value)",
        Some("Count") | Some("count") => "count()",
        _ => "avg(value)",
    }
}

fn parse_metric_interval_sql(
    start: chrono::DateTime<chrono::Utc>,
    end: chrono::DateTime<chrono::Utc>,
    requested: Option<&str>,
) -> &'static str {
    match requested.map(str::trim) {
        Some("1m") | Some("1 Minute") => "INTERVAL 1 MINUTE",
        Some("5m") | Some("5 Minutes") => "INTERVAL 5 MINUTE",
        Some("15m") | Some("15 Minutes") => "INTERVAL 15 MINUTE",
        Some("1h") | Some("1 Hour") => "INTERVAL 1 HOUR",
        Some("1d") | Some("1 Day") => "INTERVAL 1 DAY",
        _ => {
            let span_secs = (end - start).num_seconds().max(60);
            if span_secs <= 3600 {
                "INTERVAL 1 MINUTE"
            } else if span_secs <= 6 * 3600 {
                "INTERVAL 5 MINUTE"
            } else if span_secs <= 24 * 3600 {
                "INTERVAL 15 MINUTE"
            } else if span_secs <= 7 * 86_400 {
                "INTERVAL 1 HOUR"
            } else {
                "INTERVAL 1 DAY"
            }
        }
    }
}

async fn dashboard_metrics_aggregate(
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
    let query_obj = aggregate_by
        .get("query")
        .and_then(Value::as_object)
        .ok_or_else(|| PlatformError::BadData("aggregateBy.query is required.".to_string()))?;
    let requested_name = query_obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("Metric name is required.".to_string()))?;

    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let allowed_names = collect_public_dashboard_metrics_used(&drawn_view_config);
    if !allowed_names.iter().any(|n| n == requested_name) {
        return Err(PlatformError::BadData(
            "This metric is not part of this dashboard.".to_string(),
        ));
    }

    let now = state.config.now();
    let start_ts = aggregate_by
        .get("startTimestamp")
        .and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or_else(|| now - chrono::Duration::hours(1));
    let end_ts = aggregate_by
        .get("endTimestamp")
        .and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or(now);
    if start_ts >= end_ts {
        return Err(PlatformError::BadData(
            "startTimestamp must be before endTimestamp.".to_string(),
        ));
    }

    let agg_fn =
        parse_metric_aggregation_fn(aggregate_by.get("aggregationType").and_then(Value::as_str));
    let interval_sql = parse_metric_interval_sql(
        start_ts,
        end_ts,
        aggregate_by
            .get("aggregationInterval")
            .and_then(Value::as_str),
    );

    let mut data_points: Vec<Value> = Vec::new();
    if let Some(ch) = state.store.clickhouse_client() {
        let mut stmt = Statement::from_sql(format!(
            "SELECT toStartOfInterval(time, {interval_sql}) AS timestamp, {agg_fn} AS value FROM "
        ));
        stmt.push_identifier(ch.database());
        stmt.push_sql(".MetricItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, dash.project_id.clone());
        stmt.push_sql(" AND name = ");
        stmt.push_param(ChParamType::String, requested_name.to_string());
        stmt.push_sql(" AND time >= ");
        stmt.push_param(
            ChParamType::DateTime,
            start_ts.format("%Y-%m-%d %H:%M:%S").to_string(),
        );
        stmt.push_sql(" AND time <= ");
        stmt.push_param(
            ChParamType::DateTime,
            end_ts.format("%Y-%m-%d %H:%M:%S").to_string(),
        );
        if let Some(attrs) = query_obj.get("attributes").and_then(Value::as_object) {
            for (k, v) in attrs {
                if let Some(val_str) = v.as_str() {
                    stmt.push_sql(" AND attributes[");
                    stmt.push_param(ChParamType::String, k.clone());
                    stmt.push_sql("] = ");
                    stmt.push_param(ChParamType::String, val_str.to_string());
                }
            }
        }
        stmt.push_sql(" GROUP BY timestamp ORDER BY timestamp ASC LIMIT 10000");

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
                    let val = row
                        .get("value")
                        .and_then(|v| wire_value_to_f64(v, "MetricItemV3.value").ok())
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0);
                    data_points.push(json!({
                        "timestamp": ts.to_rfc3339(),
                        "value": val,
                    }));
                }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    dashboard_id = %dash.id,
                    metric = %requested_name,
                    "Failed to query MetricItemV3 from ClickHouse for public dashboard."
                );
            }
        }
    }

    Ok(Json(json!({
        "data": data_points,
        "truncated": false,
    })))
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

/// Public-safe PromQL execution on a dashboard (`DashboardAPI`'s `/promql-query`):
/// accepts Node's `{ componentId, queryIndex, startDate, endDate, variables, sort }`
/// (plus legacy `widgetId` fallback alias), runs ONLY the widget's STORED query
/// with validated variable selections over the caller's window, and returns
/// Node's `{ resultKind, result }` shape.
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
    let (raw_stored_query, result_kind) = if let Some(widget) = drawn_widgets
        .iter()
        .find(|w| w.component_id == component_id)
    {
        let query = widget.queries.get(query_index).ok_or_else(|| {
            PlatformError::BadData("This query is not part of this widget.".to_string())
        })?;
        (query.as_str(), widget.result_kind)
    } else if query_index == 0 {
        let query = dash
            .stored_promql_queries
            .get(component_id)
            .ok_or_else(|| {
                PlatformError::NotFound("This widget is not part of this dashboard.".to_string())
            })?;
        (query.as_str(), "TimeSeries")
    } else {
        return Err(PlatformError::NotFound(
            "This widget is not part of this dashboard.".to_string(),
        ));
    };

    let drawn_view_config = get_drawn_view_config(&dash.view_config);
    let variables =
        resolve_dashboard_variable_selections(&drawn_view_config, body.get("variables"));
    let interpolated = interpolate_dashboard_promql_variables(raw_stored_query, &variables)?;
    if interpolated.chars().count() > 100_000 {
        return Err(PlatformError::BadData(
            "This widget's query is too long to run.".to_string(),
        ));
    }

    let range_secs = (end_date - start_date).num_seconds().max(60) as u64;
    let step_secs = (range_secs / 250).max(1);

    let result = state
        .data_source_executor
        .execute_query(DataSourceQueryRequest {
            project_id: &dash.project_id,
            source: None,
            query: &interpolated,
            result_kind,
            start_date,
            end_date,
            step_in_seconds: Some(step_secs),
            service_ids: None,
            series_labels: None,
        })
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(json!({
        "resultKind": result.result_kind,
        "result": result.result,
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
            .map_err(|err| PlatformError::Internal(format!("Database query failed: {err}")))?;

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
            .map_err(|err| PlatformError::Internal(format!("Database query failed: {err}")))?;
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

// ============================================================================
// DashboardHeaderCountsAPI (`POST /dashboard/header-counts`) and
// DashboardHomeOverviewAPI (`POST /dashboard/home-overview`)
// ============================================================================

const HOME_ATTENTION_LIST_LIMIT: usize = 5;
const HOME_OVERVIEW_SIGNAL_GRACE_MS: u64 = 250;
const DASHBOARD_LIMIT_PER_PROJECT: u32 = 10_000;
const DATA_OBSERVABILITY_MAX_FAILED_STORES: u32 = 500;
const DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS: u32 = 5_000;
const DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS: i64 = 30 * 24 * 60 * 60;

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

const DATA_OBSERVABILITY_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
    "DataObservabilityAdmin",
    "DataObservabilityMember",
    "DataObservabilityViewer",
    "ReadDataAsset",
];

const DATA_OBSERVABILITY_OBJECT_STORE_KINDS: &[&str] = &[
    "AWS S3 Bucket",
    "Google Cloud Storage Bucket",
    "Azure Storage Account",
];

const DATA_OBSERVABILITY_COUNTED_STORE_KINDS: &[&str] = &[
    "PostgreSQL",
    "MySQL",
    "SQL Server",
    "AWS Redshift Cluster",
    "Snowflake",
    "Google BigQuery Dataset",
    "ClickHouse",
    "Databricks",
    "Amazon Athena",
    "Oracle",
    "MongoDB",
    "Microsoft Dataverse",
    "AWS S3 Bucket",
    "Google Cloud Storage Bucket",
    "Azure Storage Account",
];

const DATA_OBSERVABILITY_FAILED_RUN_STATES: &[&str] = &["ABORT", "FAIL"];
const DATA_OBSERVABILITY_ATTENTION_CHECK_HEALTHS: &[&str] = &["Failing", "Could Not Run"];

const DATA_ATTENTION_KIND_ORDER: &[&str] = &[
    "Collection Failed",
    "Pipeline Failed",
    "Pipeline Stopped",
    "Check Failing",
    "Reconciliation Drifted",
    "Data Product Late",
    "Table Late",
    "Pipeline Late",
    "Check Could Not Run",
    "Reconciliation Could Not Run",
];

fn dashboard_pg_service(pool: &sqlx::PgPool, state: &PlatformDomainState) -> PgService {
    let config = PgServiceConfig {
        encryption_secret: state.config.encryption_secret.clone(),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
        rbac: RbacEngine::new().with_billing_enabled(state.config.is_billing_enabled),
        ..PgServiceConfig::default()
    };
    PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config)
}

fn db_table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("Unknown table: {name}")))
}

fn map_db_error(err: DbError) -> PlatformError {
    match err {
        DbError::BadData(msg)
        | DbError::NameTaken { message: msg, .. }
        | DbError::ValueTaken { message: msg, .. }
        | DbError::ReauthenticationRequired { message: msg, .. }
        | DbError::Conflict(msg) => PlatformError::BadData(msg),
        DbError::NotAuthenticated(msg) => PlatformError::NotAuthenticated(msg),
        DbError::NotAuthorized(msg)
        | DbError::Forbidden(msg)
        | DbError::PaymentRequired(msg)
        | DbError::SsoRequired(msg) => PlatformError::NotAuthorized(msg),
        DbError::NotFound(msg) | DbError::TenantNotFound(msg) => PlatformError::NotFound(msg),
        DbError::TooManyRequests(msg)
        | DbError::Database(msg)
        | DbError::ServiceUnavailable(msg)
        | DbError::QueryTimeout(msg) => PlatformError::Internal(msg),
    }
}

fn is_permission_refusal(err: &DbError) -> bool {
    matches!(
        err,
        DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::PaymentRequired(_)
            | DbError::NotAuthenticated(_)
    )
}

fn json_object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

fn includes_value<S: AsRef<str>>(values: &[S]) -> Value {
    json!({
        "_type": "Includes",
        "value": values.iter().map(|v| Value::String(v.as_ref().to_string())).collect::<Vec<_>>()
    })
}

fn has_data_observability_read(principal: &CallerPrincipal) -> bool {
    if principal.is_master_admin {
        return true;
    }
    DATA_OBSERVABILITY_READ_PERMISSIONS.iter().any(|perm| {
        principal.permissions.contains(*perm) && !principal.blocked_permissions.contains(*perm)
    })
}

fn unique_caller_project_ids(props: &InteractionProps) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    if let Some(ref global) = props.user_global_access_permission {
        for pid in &global.project_ids {
            let trimmed = pid.trim();
            let lower = trimmed.to_ascii_lowercase();
            if !lower.is_empty() && seen.insert(lower) {
                out.push(trimmed.to_string());
            }
        }
    }
    for pid in props.user_tenant_access_permission.keys() {
        let trimmed = pid.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.is_empty() && seen.insert(lower) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn row_id_of(row: &PgRow, column: &str) -> String {
    row.get(column)
        .and_then(ou_db_pg::relation_id::read)
        .unwrap_or_default()
}

fn row_str<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn row_timestamp(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    let raw = row.get(column)?;
    let text = match raw {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => obj.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn is_store_connected(row: &PgRow) -> bool {
    let has_str = |col: &str| row_str(row, col).is_some();
    let has_id = |col: &str| !row_id_of(row, col).is_empty();
    let kind = row_str(row, "kind").unwrap_or_default();
    has_str("connectionString")
        || has_id("scanProbeId")
        || has_id("tableHealthDatabaseServerId")
        || (kind == "Google BigQuery Dataset" && has_id("cloudConnectionId"))
        || (DATA_OBSERVABILITY_OBJECT_STORE_KINDS.contains(&kind)
            && has_id("cloudConnectionId")
            && has_str("watchedPaths"))
}

/// Resolves created state IDs (`isCreatedState = true`) across `project_ids` for `state_table`.
async fn resolve_created_state_ids(
    service: &PgService,
    state_table: &str,
    project_ids: &[String],
) -> Result<Option<Vec<String>>, DbError> {
    if project_ids.is_empty() {
        return Ok(None);
    }
    let table = db_table(state_table)?;
    let query = json_object([
        ("projectId", includes_value(project_ids)),
        ("isCreatedState", json!(true)),
    ]);
    let select = json_object([("_id", json!(true))]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            DASHBOARD_LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let ids = found
        .rows
        .iter()
        .map(|r| row_id_of(r, "_id"))
        .filter(|id| !id.is_empty())
        .collect();
    Ok(Some(ids))
}

/// Resolves unresolved state IDs (`ResolvedStateUtil.getUnresolvedStateIds`) for one project.
async fn resolve_unresolved_state_ids(
    service: &PgService,
    state_table: &str,
    project_id: &str,
) -> Result<Vec<String>, DbError> {
    let Some(definition) = state_order::state_list_of_table(state_table) else {
        return Err(DbError::Database(format!(
            "No state list definition for {state_table}"
        )));
    };
    let table = db_table(state_table)?;
    let query = json_object([("projectId", json!(project_id))]);
    let select = json_object([
        ("_id", json!(true)),
        ("order", json!(true)),
        ("isCreatedState", json!(true)),
        ("isAcknowledgedState", json!(true)),
        ("isResolvedState", json!(true)),
        ("isArchived", json!(true)),
    ]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            DASHBOARD_LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|r| state_order::to_state_list_row(definition, r))
        .collect();
    let unresolved = state_order::sort_rows(&rows)
        .into_iter()
        .filter(|row| {
            !row.id.is_empty()
                && !row.has("isResolvedState")
                && state_order::reached_built_in(definition, &rows, row) != Some("isResolvedState")
        })
        .map(|row| row.id)
        .collect();
    Ok(unresolved)
}

/// Resolves in-progress scheduled maintenance state IDs (`ScheduledMaintenanceStartUtil.getInProgressStateIds`).
async fn resolve_in_progress_maintenance_state_ids(
    service: &PgService,
    project_id: &str,
) -> Result<Vec<String>, DbError> {
    let Some(definition) = state_order::state_list_of_table("ScheduledMaintenanceState") else {
        return Err(DbError::Database(
            "No state list definition for ScheduledMaintenanceState".to_string(),
        ));
    };
    let table = db_table("ScheduledMaintenanceState")?;
    let query = json_object([("projectId", json!(project_id))]);
    let select = json_object([
        ("_id", json!(true)),
        ("order", json!(true)),
        ("isScheduledState", json!(true)),
        ("isOngoingState", json!(true)),
        ("isEndedState", json!(true)),
        ("isResolvedState", json!(true)),
        ("isArchived", json!(true)),
    ]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            DASHBOARD_LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|r| state_order::to_state_list_row(definition, r))
        .collect();
    let in_progress = state_order::sort_rows(&rows)
        .into_iter()
        .filter(|row| {
            if row.id.is_empty() {
                return false;
            }
            if row.has("isEndedState") || row.has("isResolvedState") {
                return false;
            }
            let reached = state_order::reached_built_in(definition, &rows, row);
            row.has("isOngoingState") || reached == Some("isOngoingState")
        })
        .map(|row| row.id)
        .collect();
    Ok(in_progress)
}

/// Resolves open security case status IDs (`SecurityCaseStatuses.getOpenStatusIds`), read with the caller's own permissions.
async fn resolve_open_security_case_status_ids(
    service: &PgService,
    project_id: &str,
    props: &InteractionProps,
) -> Result<Vec<String>, DbError> {
    let Some(definition) = state_order::state_list_of_table("SecurityCaseStatus") else {
        return Err(DbError::Database(
            "No state list definition for SecurityCaseStatus".to_string(),
        ));
    };
    let table = db_table("SecurityCaseStatus")?;
    let query = json_object([("projectId", json!(project_id))]);
    let select = json_object([
        ("_id", json!(true)),
        ("order", json!(true)),
        ("isArchived", json!(true)),
        ("isNewStatus", json!(true)),
        ("isAcknowledgedStatus", json!(true)),
        ("isContainedStatus", json!(true)),
        ("isClosedStatus", json!(true)),
    ]);
    let sort = json_object([("order", json!("ASC"))]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            Some(&sort),
            0,
            DASHBOARD_LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|r| state_order::to_state_list_row(definition, r))
        .collect();
    let open = state_order::sort_rows(&rows)
        .into_iter()
        .filter(|row| {
            !row.id.is_empty()
                && !row.has("isClosedStatus")
                && state_order::reached_built_in(definition, &rows, row) != Some("isClosedStatus")
        })
        .map(|row| row.id)
        .collect();
    Ok(open)
}

/// Runs a header count closure: permission refusals degrade cleanly to `0`, while
/// real database/internal errors propagate so failures are never silently masked as `0`.
async fn count_or_zero_if_unauthorized<F, Fut>(loader: F) -> Result<u64, PlatformError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<u64, DbError>>,
{
    match loader().await {
        Ok(count) => Ok(count),
        Err(ref err) if is_permission_refusal(err) => Ok(0),
        Err(err) => Err(map_db_error(err)),
    }
}

async fn count_data_observability_attention(
    service: &PgService,
    project_id: &str,
    props: &InteractionProps,
    principal: &CallerPrincipal,
    now: DateTime<Utc>,
) -> Result<u64, DbError> {
    if !has_data_observability_read(principal) {
        return Err(DbError::NotAuthorized(
            "You do not have permission to read Data Observability.".to_string(),
        ));
    }
    let root = InteractionProps::root();
    let late_before = (now - ChronoDuration::seconds(1)).to_rfc3339();
    let now_iso = now.to_rfc3339();
    let retired_before =
        (now - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)).to_rfc3339();
    let retired_before_gt_or_null = (now
        - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)
        - ChronoDuration::milliseconds(1))
    .to_rfc3339();

    let stores_table = db_table("DataStore")?;
    let assets_table = db_table("DataAsset")?;
    let pipelines_table = db_table("DataPipeline")?;
    let checks_table = db_table("DataCheck")?;
    let products_table = db_table("DataProduct")?;
    let reconciliations_table = db_table("DataReconciliation")?;

    let reads_all_assets = principal.reads_every_record_of("DataAsset");
    let asset_props = if reads_all_assets { &root } else { props };
    let pipeline_props = if principal.reads_every_record_of("DataPipeline") {
        &root
    } else {
        props
    };
    let check_props = if principal.reads_every_record_of("DataCheck") {
        &root
    } else {
        props
    };

    let failed_stores_fut = async {
        let select = json_object([
            ("_id", json!(true)),
            ("kind", json!(true)),
            ("connectionString", json!(true)),
            ("scanProbeId", json!(true)),
            ("cloudConnectionId", json!(true)),
            ("watchedPaths", json!(true)),
            ("tableHealthDatabaseServerId", json!(true)),
        ]);
        let found = service
            .find_by(
                stores_table,
                json_object([
                    ("projectId", json!(project_id)),
                    ("isArchived", json!(false)),
                    ("isTableHealthEnabled", json!(true)),
                    ("tableHealthStatus", json!("Failed")),
                    (
                        "kind",
                        includes_value(DATA_OBSERVABILITY_COUNTED_STORE_KINDS),
                    ),
                ]),
                Some(&select),
                None,
                0,
                DATA_OBSERVABILITY_MAX_FAILED_STORES,
                &root,
                false,
            )
            .await?;
        let connected: Vec<String> = found
            .rows
            .iter()
            .filter(|row| is_store_connected(row))
            .map(|row| row_id_of(row, "_id"))
            .filter(|id| !id.is_empty())
            .collect();
        if reads_all_assets || connected.is_empty() {
            return Ok::<u64, DbError>(connected.len() as u64);
        }
        let mut visible = 0u64;
        for store_id in connected {
            let count = service
                .count_by(
                    assets_table,
                    json_object([
                        ("projectId", json!(project_id)),
                        ("dataStoreId", json!(store_id)),
                    ]),
                    None,
                    asset_props,
                    false,
                )
                .await?
                .count;
            if count > 0 {
                visible += 1;
            }
        }
        Ok(visible)
    };

    let late_tables_fut = service.count_by(
        assets_table,
        json_object([
            ("projectId", json!(project_id)),
            ("isDropped", json!(false)),
            (
                "lateAt",
                json!({ "_type": "LessThanOrEqual", "value": late_before }),
            ),
        ]),
        None,
        asset_props,
        false,
    );

    let failed_pipelines_fut = service.count_by(
        pipelines_table,
        json_object([
            ("projectId", json!(project_id)),
            (
                "lastRunState",
                includes_value(DATA_OBSERVABILITY_FAILED_RUN_STATES),
            ),
            (
                "lastRunStartedAt",
                json!({ "_type": "GreaterThanOrNull", "value": retired_before_gt_or_null }),
            ),
            ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
        ]),
        None,
        pipeline_props,
        false,
    );

    let late_pipelines_fut = service.count_by(
        pipelines_table,
        json_object([
            ("projectId", json!(project_id)),
            (
                "lateAt",
                json!({ "_type": "LessThanOrEqual", "value": now_iso }),
            ),
            (
                "lastRunStartedAt",
                json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
            ),
            (
                "lastRunState",
                json!({
                    "_type": "IncludesNoneOrNull",
                    "value": DATA_OBSERVABILITY_FAILED_RUN_STATES
                }),
            ),
            ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
        ]),
        None,
        pipeline_props,
        false,
    );

    let stopped_pipelines_fut = service.count_by(
        pipelines_table,
        json_object([
            ("projectId", json!(project_id)),
            (
                "circuitBreakerStoppedAt",
                json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
            ),
        ]),
        None,
        pipeline_props,
        false,
    );

    let checks_fut = service.count_by(
        checks_table,
        json_object([
            ("projectId", json!(project_id)),
            ("dataReconciliationId", json!({ "_type": "IsNull" })),
            (
                "health",
                includes_value(DATA_OBSERVABILITY_ATTENTION_CHECK_HEALTHS),
            ),
        ]),
        None,
        check_props,
        false,
    );

    let late_products_fut = service.count_by(
        products_table,
        json_object([("projectId", json!(project_id)), ("status", json!("Late"))]),
        None,
        &root,
        false,
    );

    let reconciliations_fut = service.count_by(
        reconciliations_table,
        json_object([
            ("projectId", json!(project_id)),
            ("status", includes_value(&["Drifted", "Failed"])),
        ]),
        None,
        &root,
        false,
    );

    let (
        failed_stores,
        late_tables,
        failed_pipelines,
        late_pipelines,
        stopped_pipelines,
        checks,
        late_products,
        reconciliations,
    ) = tokio::try_join!(
        failed_stores_fut,
        late_tables_fut,
        failed_pipelines_fut,
        late_pipelines_fut,
        stopped_pipelines_fut,
        checks_fut,
        late_products_fut,
        reconciliations_fut,
    )?;

    Ok(failed_stores
        + late_tables.count
        + failed_pipelines.count
        + late_pipelines.count
        + stopped_pipelines.count
        + checks.count
        + late_products.count
        + reconciliations.count)
}

#[derive(Debug)]
struct DataAttentionCandidate {
    kind: &'static str,
    name: String,
    where_text: Option<String>,
    message: Option<String>,
    overdue_by_seconds: i64,
    since: Option<DateTime<Utc>>,
    data_store_id: Option<String>,
    data_asset_id: Option<String>,
    data_pipeline_id: Option<String>,
    data_check_id: Option<String>,
    data_product_id: Option<String>,
    data_reconciliation_id: Option<String>,
}

impl DataAttentionCandidate {
    fn kind_rank(&self) -> usize {
        DATA_ATTENTION_KIND_ORDER
            .iter()
            .position(|k| *k == self.kind)
            .unwrap_or(DATA_ATTENTION_KIND_ORDER.len())
    }

    fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "name": self.name,
            "where": self.where_text,
            "message": self.message,
            "overdueBySeconds": self.overdue_by_seconds,
            "since": self.since.map(|dt| dt.to_rfc3339()),
            "dataStoreId": self.data_store_id,
            "dataAssetId": self.data_asset_id,
            "dataPipelineId": self.data_pipeline_id,
            "dataCheckId": self.data_check_id,
            "dataProductId": self.data_product_id,
            "dataReconciliationId": self.data_reconciliation_id,
            "alert": Value::Null,
        })
    }
}

async fn read_data_observability_attention_items(
    service: &PgService,
    project_id: &str,
    props: &InteractionProps,
    principal: &CallerPrincipal,
    now: DateTime<Utc>,
) -> Result<(Vec<Value>, u64), DbError> {
    if !has_data_observability_read(principal) {
        return Err(DbError::NotAuthorized(
            "You do not have permission to read Data Observability.".to_string(),
        ));
    }
    let root = InteractionProps::root();
    let late_before = (now - ChronoDuration::seconds(1)).to_rfc3339();
    let now_iso = now.to_rfc3339();
    let retired_before =
        (now - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)).to_rfc3339();
    let retired_before_gt_or_null = (now
        - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)
        - ChronoDuration::milliseconds(1))
    .to_rfc3339();

    let reads_all_assets = principal.reads_every_record_of("DataAsset");
    let asset_props = if reads_all_assets { &root } else { props };
    let pipeline_props = if principal.reads_every_record_of("DataPipeline") {
        &root
    } else {
        props
    };
    let check_props = if principal.reads_every_record_of("DataCheck") {
        &root
    } else {
        props
    };

    let stores_table = db_table("DataStore")?;
    let assets_table = db_table("DataAsset")?;
    let pipelines_table = db_table("DataPipeline")?;
    let checks_table = db_table("DataCheck")?;
    let products_table = db_table("DataProduct")?;
    let reconciliations_table = db_table("DataReconciliation")?;

    let stores_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("kind", json!(true)),
        ("tableHealthMessage", json!(true)),
        ("tableHealthAttemptedAt", json!(true)),
        ("tableHealthCollectedAt", json!(true)),
        ("connectionString", json!(true)),
        ("scanProbeId", json!(true)),
        ("cloudConnectionId", json!(true)),
        ("watchedPaths", json!(true)),
        ("tableHealthDatabaseServerId", json!(true)),
    ]);
    let assets_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("assetKey", json!(true)),
        ("dataStoreId", json!(true)),
        ("dataStoreName", json!(true)),
        ("lastChangedAt", json!(true)),
        ("lateAt", json!(true)),
    ]);
    let assets_sort = json_object([("lateAt", json!("ASC"))]);
    let failed_pipes_select = json_object([
        ("_id", json!(true)),
        ("jobName", json!(true)),
        ("jobNamespace", json!(true)),
        ("lastErrorMessage", json!(true)),
        ("lastFailureAt", json!(true)),
        ("lastRunStartedAt", json!(true)),
    ]);
    let late_pipes_select = json_object([
        ("_id", json!(true)),
        ("jobName", json!(true)),
        ("jobNamespace", json!(true)),
        ("lateAt", json!(true)),
        ("lastRunStartedAt", json!(true)),
    ]);
    let stopped_pipes_select = json_object([
        ("_id", json!(true)),
        ("jobName", json!(true)),
        ("jobNamespace", json!(true)),
        ("circuitBreakerStoppedAt", json!(true)),
    ]);
    let checks_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("health", json!(true)),
        ("lastRunMessage", json!(true)),
        ("lastRunAt", json!(true)),
        ("dataAssetId", json!(true)),
        ("dataStoreId", json!(true)),
    ]);
    let products_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("statusChangedAt", json!(true)),
        ("dataAsOf", json!(true)),
    ]);
    let reconciliations_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("status", json!(true)),
        ("statusMessage", json!(true)),
        ("statusChangedAt", json!(true)),
        ("comparedAt", json!(true)),
    ]);

    let (
        failed_stores,
        late_tables,
        failed_pipelines,
        late_pipelines,
        stopped_pipelines,
        checks,
        late_products,
        reconciliations,
    ) = tokio::try_join!(
        service.find_by(
            stores_table,
            json_object([
                ("projectId", json!(project_id)),
                ("isArchived", json!(false)),
                ("isTableHealthEnabled", json!(true)),
                ("tableHealthStatus", json!("Failed")),
                (
                    "kind",
                    includes_value(DATA_OBSERVABILITY_COUNTED_STORE_KINDS)
                ),
            ]),
            Some(&stores_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_FAILED_STORES,
            &root,
            false,
        ),
        service.find_by(
            assets_table,
            json_object([
                ("projectId", json!(project_id)),
                ("isDropped", json!(false)),
                (
                    "lateAt",
                    json!({ "_type": "LessThanOrEqual", "value": late_before })
                ),
            ]),
            Some(&assets_select),
            Some(&assets_sort),
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            asset_props,
            false,
        ),
        service.find_by(
            pipelines_table,
            json_object([
                ("projectId", json!(project_id)),
                (
                    "lastRunState",
                    includes_value(DATA_OBSERVABILITY_FAILED_RUN_STATES)
                ),
                (
                    "lastRunStartedAt",
                    json!({ "_type": "GreaterThanOrNull", "value": retired_before_gt_or_null }),
                ),
                ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
            ]),
            Some(&failed_pipes_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            pipeline_props,
            false,
        ),
        service.find_by(
            pipelines_table,
            json_object([
                ("projectId", json!(project_id)),
                (
                    "lateAt",
                    json!({ "_type": "LessThanOrEqual", "value": now_iso })
                ),
                (
                    "lastRunStartedAt",
                    json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
                ),
                (
                    "lastRunState",
                    json!({
                        "_type": "IncludesNoneOrNull",
                        "value": DATA_OBSERVABILITY_FAILED_RUN_STATES
                    }),
                ),
                ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
            ]),
            Some(&late_pipes_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            pipeline_props,
            false,
        ),
        service.find_by(
            pipelines_table,
            json_object([
                ("projectId", json!(project_id)),
                (
                    "circuitBreakerStoppedAt",
                    json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
                ),
            ]),
            Some(&stopped_pipes_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            pipeline_props,
            false,
        ),
        service.find_by(
            checks_table,
            json_object([
                ("projectId", json!(project_id)),
                ("dataReconciliationId", json!({ "_type": "IsNull" })),
                (
                    "health",
                    includes_value(DATA_OBSERVABILITY_ATTENTION_CHECK_HEALTHS)
                ),
            ]),
            Some(&checks_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            check_props,
            false,
        ),
        service.find_by(
            products_table,
            json_object([("projectId", json!(project_id)), ("status", json!("Late"))]),
            Some(&products_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            &root,
            false,
        ),
        service.find_by(
            reconciliations_table,
            json_object([
                ("projectId", json!(project_id)),
                ("status", includes_value(&["Drifted", "Failed"])),
            ]),
            Some(&reconciliations_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            &root,
            false,
        ),
    )?;

    let mut items: Vec<DataAttentionCandidate> = Vec::new();

    for row in &failed_stores.rows {
        if !is_store_connected(row) {
            continue;
        }
        let store_id = row_id_of(row, "_id");
        if store_id.is_empty() {
            continue;
        }
        if !reads_all_assets {
            let readable = service
                .count_by(
                    assets_table,
                    json_object([
                        ("projectId", json!(project_id)),
                        ("dataStoreId", json!(&store_id)),
                    ]),
                    None,
                    asset_props,
                    false,
                )
                .await?
                .count;
            if readable == 0 {
                continue;
            }
        }
        items.push(DataAttentionCandidate {
            kind: "Collection Failed",
            name: row_str(row, "name").unwrap_or("Data store").to_string(),
            where_text: row_str(row, "kind").map(str::to_string),
            message: row_str(row, "tableHealthMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "tableHealthAttemptedAt")
                .or_else(|| row_timestamp(row, "tableHealthCollectedAt")),
            data_store_id: Some(store_id),
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &failed_pipelines.rows {
        let id = row_id_of(row, "_id");
        items.push(DataAttentionCandidate {
            kind: "Pipeline Failed",
            name: row_str(row, "jobName").unwrap_or("Pipeline").to_string(),
            where_text: row_str(row, "jobNamespace").map(str::to_string),
            message: row_str(row, "lastErrorMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "lastFailureAt")
                .or_else(|| row_timestamp(row, "lastRunStartedAt")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: (!id.is_empty()).then_some(id),
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &stopped_pipelines.rows {
        let id = row_id_of(row, "_id");
        items.push(DataAttentionCandidate {
            kind: "Pipeline Stopped",
            name: row_str(row, "jobName").unwrap_or("Pipeline").to_string(),
            where_text: row_str(row, "jobNamespace").map(str::to_string),
            message: None,
            overdue_by_seconds: 0,
            since: row_timestamp(row, "circuitBreakerStoppedAt"),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: (!id.is_empty()).then_some(id),
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &checks.rows {
        let id = row_id_of(row, "_id");
        let asset_id = row_id_of(row, "dataAssetId");
        let health = row_str(row, "health").unwrap_or_default();
        let kind = if health == "Could Not Run" {
            "Check Could Not Run"
        } else {
            "Check Failing"
        };
        items.push(DataAttentionCandidate {
            kind,
            name: row_str(row, "name").unwrap_or("Check").to_string(),
            where_text: None,
            message: row_str(row, "lastRunMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "lastRunAt"),
            data_store_id: None,
            data_asset_id: (!asset_id.is_empty()).then_some(asset_id),
            data_pipeline_id: None,
            data_check_id: (!id.is_empty()).then_some(id),
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &reconciliations.rows {
        let id = row_id_of(row, "_id");
        let status = row_str(row, "status").unwrap_or_default();
        let kind = if status == "Failed" {
            "Reconciliation Could Not Run"
        } else {
            "Reconciliation Drifted"
        };
        items.push(DataAttentionCandidate {
            kind,
            name: row_str(row, "name").unwrap_or("Reconciliation").to_string(),
            where_text: None,
            message: row_str(row, "statusMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "statusChangedAt")
                .or_else(|| row_timestamp(row, "comparedAt")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: (!id.is_empty()).then_some(id),
        });
    }

    for row in &late_products.rows {
        let id = row_id_of(row, "_id");
        items.push(DataAttentionCandidate {
            kind: "Data Product Late",
            name: row_str(row, "name").unwrap_or("Data product").to_string(),
            where_text: None,
            message: None,
            overdue_by_seconds: 0,
            since: row_timestamp(row, "statusChangedAt").or_else(|| row_timestamp(row, "dataAsOf")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: (!id.is_empty()).then_some(id),
            data_reconciliation_id: None,
        });
    }

    for row in &late_tables.rows {
        let id = row_id_of(row, "_id");
        let store_id = row_id_of(row, "dataStoreId");
        let late_at = row_timestamp(row, "lateAt");
        let overdue = late_at
            .map(|at| (now - at).num_seconds().max(0))
            .unwrap_or(0);
        items.push(DataAttentionCandidate {
            kind: "Table Late",
            name: row_str(row, "name")
                .or_else(|| row_str(row, "assetKey"))
                .unwrap_or("Table")
                .to_string(),
            where_text: row_str(row, "dataStoreName").map(str::to_string),
            message: None,
            overdue_by_seconds: overdue,
            since: row_timestamp(row, "lastChangedAt").or(late_at),
            data_store_id: (!store_id.is_empty()).then_some(store_id),
            data_asset_id: (!id.is_empty()).then_some(id),
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &late_pipelines.rows {
        let id = row_id_of(row, "_id");
        let late_at = row_timestamp(row, "lateAt");
        let overdue = late_at
            .map(|at| (now - at).num_seconds().max(0))
            .unwrap_or(0);
        items.push(DataAttentionCandidate {
            kind: "Pipeline Late",
            name: row_str(row, "jobName").unwrap_or("Pipeline").to_string(),
            where_text: row_str(row, "jobNamespace").map(str::to_string),
            message: None,
            overdue_by_seconds: overdue,
            since: late_at.or_else(|| row_timestamp(row, "lastRunStartedAt")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: (!id.is_empty()).then_some(id),
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    items.sort_by(|a, b| {
        a.kind_rank()
            .cmp(&b.kind_rank())
            .then_with(|| b.overdue_by_seconds.cmp(&a.overdue_by_seconds))
            .then_with(|| match (a.since, b.since) {
                (Some(sa), Some(sb)) => sa.cmp(&sb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.name.cmp(&b.name))
    });

    let count = items.len() as u64;
    let top = items
        .into_iter()
        .take(HOME_ATTENTION_LIST_LIMIT)
        .map(|item| item.to_json())
        .collect();
    Ok((top, count))
}

/// Hydrates per-project permissions across every project the caller belongs to
/// when a single-tenant request (such as `Header.tsx`'s `POST /dashboard/header-counts`,
/// which carries `tenantid` without `is-multi-tenant-query`) needs multi-tenant counts.
///
/// Mirrors Node's `TenantPermission.addTenantScopeToQuery`, which loads each
/// project's permissions on demand for every project in
/// `userGlobalAccessPermission.projectIds` (skipping blocked projects and projects
/// awaiting SSO sign-in).
async fn hydrate_multi_tenant_permissions(
    pool: &sqlx::PgPool,
    state: &PlatformDomainState,
    headers: &HeaderMap,
    multi_tenant_props: &mut InteractionProps,
) -> Result<(), PlatformError> {
    if multi_tenant_props.is_master_admin || multi_tenant_props.user_type != UserType::User {
        return Ok(());
    }
    let Some(user_id) = multi_tenant_props.user_id.clone() else {
        return Ok(());
    };

    let mut candidate_project_ids: Vec<String> = multi_tenant_props
        .user_global_access_permission
        .as_ref()
        .map(|global| global.project_ids.clone())
        .unwrap_or_default();

    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(state.config.encryption_secret.clone()),
            previous_encryption_secret: state.config.previous_encryption_secret.clone(),
            billing_enabled: state.config.is_billing_enabled,
            ..Default::default()
        },
        state.config.token_signing_key.clone(),
    );

    if candidate_project_ids.is_empty() {
        let global = resolver
            .get_user_global_permissions(&user_id)
            .await
            .map_err(map_db_error)?;
        if !global.project_ids.is_empty() {
            candidate_project_ids = global.project_ids.clone();
            multi_tenant_props.user_global_access_permission = Some(global);
        }
    }

    for pid in candidate_project_ids {
        let key = pid.trim().to_ascii_lowercase();
        if key.is_empty()
            || multi_tenant_props
                .user_tenant_access_permission
                .contains_key(&key)
        {
            continue;
        }
        let Some(project) = resolver.get_project(&pid).await.map_err(map_db_error)? else {
            continue;
        };
        if project.is_blocked {
            continue;
        }
        if project.requires_sso {
            let sso = resolver
                .check_project_sso(&user_id, &pid, headers)
                .await
                .map_err(map_db_error)?;
            if sso == SsoCheckStatus::Awaited {
                multi_tenant_props.user_tenant_access_permission.insert(
                    key,
                    UserTenantAccessPermission {
                        permissions: Vec::new(),
                        is_sso_sign_in_awaited: true,
                    },
                );
                continue;
            }
        }
        if let Some(tenant_perms) = resolver
            .get_user_tenant_permissions(&user_id, &pid)
            .await
            .map_err(map_db_error)?
        {
            multi_tenant_props
                .user_tenant_access_permission
                .insert(key, tenant_perms);
        }
    }

    Ok(())
}

async fn dashboard_header_counts(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let principal = headers.require_principal()?;
    let props = headers.props()?.clone();
    let req_obj = parse_optional_json_object(&body)?;

    let include_security_events = req_obj.get("includeSecurityEvents") == Some(&Value::Bool(true));
    let include_data_security = req_obj.get("includeDataSecurity") == Some(&Value::Bool(true));
    let include_data_observability =
        req_obj.get("includeDataObservability") == Some(&Value::Bool(true));
    let include_exceptions = req_obj.get("includeExceptions") == Some(&Value::Bool(true));
    let include_ai_insights = req_obj.get("includeAiInsights") == Some(&Value::Bool(true));

    let project_id = props.normalized_tenant_id();
    let has_project_access = project_id.as_deref().is_some_and(|pid| {
        props.is_master_admin
            || props.user_type == UserType::Api
            || props
                .tenant_access(pid)
                .is_some_and(|access| !access.is_sso_sign_in_awaited)
    });

    let Some(pool) = state.store.pg_pool() else {
        let security_cases_count = if has_project_access && include_security_events {
            if let Some(ref pid) = project_id {
                state.store.list_security_cases(pid).await?.len() as u64
            } else {
                0
            }
        } else {
            0
        };
        return Ok(Json(json!({
            "incidentsCount": 0,
            "alertsCount": 0,
            "alertEpisodesCount": 0,
            "incidentEpisodesCount": 0,
            "invitationsCount": 0,
            "securityCasesCount": security_cases_count,
            "securityApprovalsCount": 0,
            "dataSecurityIssuesCount": 0,
            "dataObservabilityIssuesCount": 0,
            "unresolvedExceptionsCount": 0,
            "aiInsightsCount": 0,
        })));
    };

    let service = dashboard_pg_service(pool, &state);
    let mut multi_tenant_props = props.clone();
    multi_tenant_props.tenant_id = None;
    multi_tenant_props.is_multi_tenant_request = true;
    multi_tenant_props.is_root = false;
    hydrate_multi_tenant_permissions(pool, &state, &headers, &mut multi_tenant_props).await?;

    let mut project_props = props.clone();
    project_props.is_multi_tenant_request = false;
    project_props.is_root = false;

    let caller_project_ids = unique_caller_project_ids(&multi_tenant_props);
    let (created_incident_state_ids, created_alert_state_ids) = tokio::try_join!(
        resolve_created_state_ids(&service, "IncidentState", &caller_project_ids),
        resolve_created_state_ids(&service, "AlertState", &caller_project_ids),
    )
    .map_err(map_db_error)?;

    let incidents_fut = count_or_zero_if_unauthorized(|| async {
        let query = match &created_incident_state_ids {
            Some(ids) if ids.is_empty() => return Ok(0),
            Some(ids) => json_object([("currentIncidentStateId", includes_value(ids))]),
            None => json_object([("currentIncidentState", json!({ "isCreatedState": true }))]),
        };
        Ok(service
            .count_by(
                db_table("Incident")?,
                query,
                None,
                &multi_tenant_props,
                false,
            )
            .await?
            .count)
    });

    let alerts_fut = count_or_zero_if_unauthorized(|| async {
        let query = match &created_alert_state_ids {
            Some(ids) if ids.is_empty() => return Ok(0),
            Some(ids) => json_object([("currentAlertStateId", includes_value(ids))]),
            None => json_object([("currentAlertState", json!({ "isCreatedState": true }))]),
        };
        Ok(service
            .count_by(db_table("Alert")?, query, None, &multi_tenant_props, false)
            .await?
            .count)
    });

    let alert_episodes_fut = count_or_zero_if_unauthorized(|| async {
        let query = match &created_alert_state_ids {
            Some(ids) if ids.is_empty() => return Ok(0),
            Some(ids) => json_object([("currentAlertStateId", includes_value(ids))]),
            None => json_object([("currentAlertState", json!({ "isCreatedState": true }))]),
        };
        Ok(service
            .count_by(
                db_table("AlertEpisode")?,
                query,
                None,
                &multi_tenant_props,
                false,
            )
            .await?
            .count)
    });

    let incident_episodes_fut = count_or_zero_if_unauthorized(|| async {
        let query = match &created_incident_state_ids {
            Some(ids) if ids.is_empty() => return Ok(0),
            Some(ids) => json_object([("currentIncidentStateId", includes_value(ids))]),
            None => json_object([("currentIncidentState", json!({ "isCreatedState": true }))]),
        };
        Ok(service
            .count_by(
                db_table("IncidentEpisode")?,
                query,
                None,
                &multi_tenant_props,
                false,
            )
            .await?
            .count)
    });

    let invitations_fut = count_or_zero_if_unauthorized(|| async {
        let Some(ref user_id) = props.user_id else {
            return Ok(0);
        };
        let query = json_object([
            ("userId", json!(user_id)),
            ("hasAcceptedInvitation", json!(false)),
        ]);
        Ok(service
            .count_by(
                db_table("TeamMember")?,
                query,
                None,
                &multi_tenant_props,
                false,
            )
            .await?
            .count)
    });

    let active_project = has_project_access
        .then_some(project_id.as_deref())
        .flatten();

    let security_cases_fut = async {
        let Some(pid) = active_project.filter(|_| include_security_events) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let open_ids =
                resolve_open_security_case_status_ids(&service, pid, &project_props).await?;
            if open_ids.is_empty() {
                return Ok(0);
            }
            let query = json_object([
                ("projectId", json!(pid)),
                ("securityCaseStatusId", includes_value(&open_ids)),
            ]);
            Ok(service
                .count_by(
                    db_table("SecurityCase")?,
                    query,
                    None,
                    &project_props,
                    false,
                )
                .await?
                .count)
        })
        .await
    };

    let security_approvals_fut = async {
        let Some(pid) = active_project.filter(|_| include_security_events) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let query = json_object([
                ("projectId", json!(pid)),
                ("status", json!("WaitingForApproval")),
            ]);
            Ok(service
                .count_by(
                    db_table("SecurityPlaybookRun")?,
                    query,
                    None,
                    &project_props,
                    false,
                )
                .await?
                .count)
        })
        .await
    };

    let data_security_issues_fut = async {
        let Some(pid) = active_project.filter(|_| include_data_security) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let query = json_object([("projectId", json!(pid)), ("status", json!("Open"))]);
            Ok(service
                .count_by(
                    db_table("DataSecurityIssue")?,
                    query,
                    None,
                    &project_props,
                    false,
                )
                .await?
                .count)
        })
        .await
    };

    let data_observability_issues_fut = async {
        let Some(pid) = active_project.filter(|_| include_data_observability) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            count_data_observability_attention(
                &service,
                pid,
                &project_props,
                &principal,
                state.config.now(),
            )
            .await
        })
        .await
    };

    let unresolved_exceptions_fut = async {
        let Some(pid) = active_project.filter(|_| include_exceptions) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let query = json_object([
                ("projectId", json!(pid)),
                ("isResolved", json!(false)),
                ("isArchived", json!(false)),
                (
                    "mergedIntoTelemetryExceptionId",
                    json!({ "_type": "IsNull" }),
                ),
            ]);
            Ok(service
                .count_by(
                    db_table("TelemetryException")?,
                    query,
                    None,
                    &project_props,
                    false,
                )
                .await?
                .count)
        })
        .await
    };

    let ai_insights_fut = async {
        let Some(pid) = active_project.filter(|_| include_ai_insights) else {
            return Ok::<u64, PlatformError>(0);
        };
        count_or_zero_if_unauthorized(|| async {
            let query = json_object([
                ("projectId", json!(pid)),
                ("status", includes_value(&["ActionRequired", "Detected"])),
            ]);
            Ok(service
                .count_by(db_table("AIInsight")?, query, None, &project_props, false)
                .await?
                .count)
        })
        .await
    };

    let (
        incidents_count,
        alerts_count,
        alert_episodes_count,
        incident_episodes_count,
        invitations_count,
        security_cases_count,
        security_approvals_count,
        data_security_issues_count,
        data_observability_issues_count,
        unresolved_exceptions_count,
        ai_insights_count,
    ) = tokio::try_join!(
        incidents_fut,
        alerts_fut,
        alert_episodes_fut,
        incident_episodes_fut,
        invitations_fut,
        security_cases_fut,
        security_approvals_fut,
        data_security_issues_fut,
        data_observability_issues_fut,
        unresolved_exceptions_fut,
        ai_insights_fut,
    )?;

    Ok(Json(json!({
        "incidentsCount": incidents_count,
        "alertsCount": alerts_count,
        "alertEpisodesCount": alert_episodes_count,
        "incidentEpisodesCount": incident_episodes_count,
        "invitationsCount": invitations_count,
        "securityCasesCount": security_cases_count,
        "securityApprovalsCount": security_approvals_count,
        "dataSecurityIssuesCount": data_security_issues_count,
        "dataObservabilityIssuesCount": data_observability_issues_count,
        "unresolvedExceptionsCount": unresolved_exceptions_count,
        "aiInsightsCount": ai_insights_count,
    })))
}

fn read_home_overview_string_list(
    obj: &Map<String, Value>,
    field: &str,
    allowed: &[&str],
    unknown: &mut Vec<String>,
) -> Vec<String> {
    let Some(raw) = obj.get(field) else {
        return Vec::new();
    };
    if raw.is_null() {
        return Vec::new();
    }
    let Some(arr) = raw.as_array() else {
        unknown.push(raw.to_string());
        return Vec::new();
    };
    let mut asked: Vec<String> = Vec::with_capacity(arr.len());
    for entry in arr {
        let name = match entry {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if !allowed.contains(&name.as_str()) {
            unknown.push(name);
        } else {
            asked.push(name);
        }
    }
    // Preserve canonical Node order, deduplicated.
    allowed
        .iter()
        .filter(|candidate| asked.iter().any(|name| name == *candidate))
        .map(|candidate| (*candidate).to_string())
        .collect()
}

fn read_home_overview_owners(value: Option<&Value>) -> Result<Option<Value>, PlatformError> {
    let Some(raw) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(obj) = raw.as_object() else {
        return Err(PlatformError::BadData(
            r#""owners" is the Owner filter, sent as a list's query sends it: {"_type": "OwnedBy", "match": "AnyOf", "userIds": [...], "teamIds": [...]}."#.to_string(),
        ));
    };
    if obj.get("_type").and_then(Value::as_str) != Some("OwnedBy") {
        return Err(PlatformError::BadData(
            r#""owners" is the Owner filter, sent as a list's query sends it: {"_type": "OwnedBy", "match": "AnyOf", "userIds": [...], "teamIds": [...]}."#.to_string(),
        ));
    }
    if let Some(mode) = obj.get("match").and_then(Value::as_str) {
        if !matches!(mode, "AnyOf" | "NoneOf" | "AnyOwner" | "NoOwner") {
            return Err(PlatformError::BadData(format!(
                "Unsupported OwnedBy match mode '{mode}'. Expected AnyOf, NoneOf, AnyOwner, or NoOwner."
            )));
        }
    }
    Ok(Some(raw.clone()))
}

fn with_owners_query(mut query: Map<String, Value>, owners: Option<&Value>) -> Map<String, Value> {
    if let Some(owned_by) = owners {
        query.insert("owners".to_string(), owned_by.clone());
    }
    query
}

async fn read_home_overview_page(
    service: &PgService,
    table_name: &str,
    query: Map<String, Value>,
    select: Map<String, Value>,
    sort: Map<String, Value>,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let table = db_table(table_name)?;
    let mut find_by = FindBy::new(query.clone(), props.clone());
    find_by.select = Some(select);
    find_by.sort = Some(sort);
    find_by.skip = 0;
    find_by.limit = HOME_ATTENTION_LIST_LIMIT as u32;

    let (list_res, count_res) = tokio::try_join!(
        service.find_with(table, find_by),
        service.count_by(table, query, None, props, false),
    )?;

    let items: Vec<Value> = list_res
        .rows
        .into_iter()
        .map(|row| Value::Object(encode_row_for_wire(table, row)))
        .collect();
    Ok(json!({ "items": items, "count": count_res.count }))
}

async fn read_home_overview_part_pg(
    service: &PgService,
    part: &str,
    project_id: &str,
    props: &InteractionProps,
    owners: Option<&Value>,
) -> Result<Value, DbError> {
    match part {
        "activeIncidents" => {
            let state_ids =
                resolve_unresolved_state_ids(service, "IncidentState", project_id).await?;
            if state_ids.is_empty() {
                return Ok(json!({ "items": [], "count": 0 }));
            }
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    ("currentIncidentStateId", includes_value(&state_ids)),
                ]),
                owners,
            );
            let mut select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("incidentNumber", json!(true)),
                ("incidentNumberWithPrefix", json!(true)),
                ("isPrivate", json!(true)),
                ("declaredAt", json!(true)),
                ("createdAt", json!(true)),
                (
                    "currentIncidentState",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
                (
                    "incidentSeverity",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
                ("monitors", json!({ "_id": true, "name": true })),
            ]);
            // Keep `monitors` only if caller may read Monitor through Incident.
            select =
                service
                    .rbac()
                    .without_unreadable_columns(db_table("Incident")?, &select, props);
            read_home_overview_page(
                service,
                "Incident",
                query,
                select,
                json_object([("createdAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "activeAlerts" => {
            let state_ids = resolve_unresolved_state_ids(service, "AlertState", project_id).await?;
            if state_ids.is_empty() {
                return Ok(json!({ "items": [], "count": 0 }));
            }
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    ("currentAlertStateId", includes_value(&state_ids)),
                ]),
                owners,
            );
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("alertNumber", json!(true)),
                ("alertNumberWithPrefix", json!(true)),
                ("createdAt", json!(true)),
                (
                    "currentAlertState",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
                (
                    "alertSeverity",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
            ]);
            read_home_overview_page(
                service,
                "Alert",
                query,
                select,
                json_object([("createdAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "notOperationalMonitors" => {
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    ("isArchived", json!(false)),
                    ("disableActiveMonitoring", json!(false)),
                    (
                        "currentMonitorStatus",
                        json!({
                            "isOperationalState": false,
                            "projectId": project_id,
                        }),
                    ),
                ]),
                owners,
            );
            let select = json_object([
                ("_id", json!(true)),
                ("name", json!(true)),
                ("monitorType", json!(true)),
                (
                    "currentMonitorStatus",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
            ]);
            read_home_overview_page(
                service,
                "Monitor",
                query,
                select,
                json_object([("name", json!("ASC"))]),
                props,
            )
            .await
        }
        "ongoingMaintenance" => {
            let state_ids = resolve_in_progress_maintenance_state_ids(service, project_id).await?;
            if state_ids.is_empty() {
                return Ok(json!({ "items": [], "count": 0 }));
            }
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    (
                        "currentScheduledMaintenanceStateId",
                        includes_value(&state_ids),
                    ),
                ]),
                owners,
            );
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("startsAt", json!(true)),
                ("endsAt", json!(true)),
                (
                    "currentScheduledMaintenanceState",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
            ]);
            read_home_overview_page(
                service,
                "ScheduledMaintenance",
                query,
                select,
                json_object([("startsAt", json!("ASC"))]),
                props,
            )
            .await
        }
        "slosNeedingAttention" => {
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    ("isEnabled", json!(true)),
                    ("isArchived", json!(false)),
                    (
                        "sloStatus",
                        includes_value(&["At Risk", "Budget Exhausted"]),
                    ),
                ]),
                owners,
            );
            let select = json_object([
                ("_id", json!(true)),
                ("name", json!(true)),
                ("sloStatus", json!(true)),
                ("targetPercentage", json!(true)),
                ("currentSliPercentage", json!(true)),
                ("errorBudgetRemainingPercentage", json!(true)),
            ]);
            read_home_overview_page(
                service,
                "ServiceLevelObjective",
                query,
                select,
                json_object([("errorBudgetRemainingPercentage", json!("ASC"))]),
                props,
            )
            .await
        }
        _ => Ok(json!({ "items": [], "count": 0 })),
    }
}

async fn read_home_overview_total_pg(
    service: &PgService,
    total: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let table_name = match total {
        "totalMonitors" => "Monitor",
        "totalSlos" => "ServiceLevelObjective",
        _ => return Ok(0),
    };
    let query = json_object([
        ("projectId", json!(project_id)),
        ("isArchived", json!(false)),
    ]);
    Ok(service
        .count_by(db_table(table_name)?, query, None, props, false)
        .await?
        .count)
}

async fn read_home_overview_signal_pg(
    service: &PgService,
    signal: &str,
    project_id: &str,
    props: &InteractionProps,
    principal: &CallerPrincipal,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    match signal {
        "openSecurityCases" => {
            let open_ids =
                resolve_open_security_case_status_ids(service, project_id, props).await?;
            if open_ids.is_empty() {
                return Ok(json!({ "items": [], "count": 0 }));
            }
            let query = json_object([
                ("projectId", json!(project_id)),
                ("securityCaseStatusId", includes_value(&open_ids)),
            ]);
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("caseNumber", json!(true)),
                ("caseNumberWithPrefix", json!(true)),
                ("lastDetectedAt", json!(true)),
                ("createdAt", json!(true)),
                (
                    "securityCaseStatus",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
                (
                    "securityCasePriority",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
            ]);
            read_home_overview_page(
                service,
                "SecurityCase",
                query,
                select,
                json_object([("lastDetectedAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "pendingSecurityApprovals" => {
            let run_table = db_table("SecurityPlaybookRun")?;
            let raw_select = json_object([
                ("_id", json!(true)),
                ("playbookName", json!(true)),
                ("securityCaseId", json!(true)),
                ("createdAt", json!(true)),
                (
                    "securityCase",
                    json!({
                        "_id": true,
                        "title": true,
                        "caseNumber": true,
                        "caseNumberWithPrefix": true,
                    }),
                ),
            ]);
            let select = service
                .rbac()
                .without_unreadable_columns(run_table, &raw_select, props);
            let query = json_object([
                ("projectId", json!(project_id)),
                ("status", json!("WaitingForApproval")),
            ]);
            read_home_overview_page(
                service,
                "SecurityPlaybookRun",
                query,
                select,
                json_object([("createdAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "openDataSecurityIssues" => {
            let query = json_object([("projectId", json!(project_id)), ("status", json!("Open"))]);
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("severity", json!(true)),
                ("riskScore", json!(true)),
                ("lastDetectedAt", json!(true)),
                ("createdAt", json!(true)),
            ]);
            read_home_overview_page(
                service,
                "DataSecurityIssue",
                query,
                select,
                json_object([("riskScore", json!("DESC"))]),
                props,
            )
            .await
        }
        "openDataObservabilityIssues" => {
            let (items, count) =
                read_data_observability_attention_items(service, project_id, props, principal, now)
                    .await?;
            Ok(json!({ "items": items, "count": count }))
        }
        "unresolvedExceptions" => {
            let query = json_object([
                ("projectId", json!(project_id)),
                ("isResolved", json!(false)),
                ("isArchived", json!(false)),
                (
                    "mergedIntoTelemetryExceptionId",
                    json!({ "_type": "IsNull" }),
                ),
            ]);
            let select = json_object([
                ("_id", json!(true)),
                ("exceptionType", json!(true)),
                ("message", json!(true)),
                ("occuranceCount", json!(true)),
                ("lastSeenAt", json!(true)),
                ("unhandled", json!(true)),
            ]);
            read_home_overview_page(
                service,
                "TelemetryException",
                query,
                select,
                json_object([("lastSeenAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "newAiInsights" => {
            let query = json_object([
                ("projectId", json!(project_id)),
                ("status", includes_value(&["ActionRequired", "Detected"])),
            ]);
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("severity", json!(true)),
                ("status", json!(true)),
                ("createdAt", json!(true)),
            ]);
            read_home_overview_page(
                service,
                "AIInsight",
                query,
                select,
                json_object([("createdAt", json!("DESC"))]),
                props,
            )
            .await
        }
        _ => Ok(json!({ "items": [], "count": 0 })),
    }
}

async fn dashboard_home_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let principal = headers.require_principal()?;
    let props = headers.props()?.clone();

    let req_obj = parse_optional_json_object(&body)?;
    let mut unknown_names: Vec<String> = Vec::new();
    let parts =
        read_home_overview_string_list(&req_obj, "parts", HOME_OVERVIEW_PARTS, &mut unknown_names);
    let totals = read_home_overview_string_list(
        &req_obj,
        "totals",
        HOME_OVERVIEW_TOTALS,
        &mut unknown_names,
    );
    let signals = read_home_overview_string_list(
        &req_obj,
        "signals",
        HOME_OVERVIEW_SIGNALS,
        &mut unknown_names,
    );
    let owners = read_home_overview_owners(req_obj.get("owners"))?;

    if !unknown_names.is_empty() {
        let quoted: Vec<String> = unknown_names.iter().map(|n| format!("\"{n}\"")).collect();
        return Err(PlatformError::BadData(format!(
            "Home has no part, total or signal named {}. Ask for parts among {}; totals among {}; and signals among {}.",
            quoted.join(", "),
            HOME_OVERVIEW_PARTS.join(", "),
            HOME_OVERVIEW_TOTALS.join(", "),
            HOME_OVERVIEW_SIGNALS.join(", "),
        )));
    }

    let Some(project_id) = props.normalized_tenant_id() else {
        return Err(PlatformError::BadData(
            "Home reads one project: send the project's ID in the tenantid header.".to_string(),
        ));
    };

    if !principal.is_master_admin && !principal.is_project_member {
        return Err(PlatformError::NotAuthorized(
            "You are not a member of this project.".to_string(),
        ));
    }

    let mut project_props = props;
    project_props.tenant_id = Some(project_id.clone());
    project_props.is_root = false;
    project_props.is_multi_tenant_request = false;

    let mut out = Map::new();

    if let Some(pool) = state.store.pg_pool() {
        let service = Arc::new(dashboard_pg_service(pool, &state));
        let now = state.config.now();
        let has_core = !parts.is_empty() || !totals.is_empty();

        // Start signals concurrently beside parts and totals.
        let signal_handles: Vec<(String, tokio::task::JoinHandle<Value>)> = signals
            .iter()
            .map(|signal| {
                let sig = signal.clone();
                let svc = Arc::clone(&service);
                let pid = project_id.clone();
                let p_props = project_props.clone();
                let p_principal = principal.clone();
                let handle = tokio::spawn(async move {
                    match read_home_overview_signal_pg(
                        &svc,
                        &sig,
                        &pid,
                        &p_props,
                        &p_principal,
                        now,
                    )
                    .await
                    {
                        Ok(val) => val,
                        Err(ref err) if is_permission_refusal(err) => {
                            json!({ "items": [], "count": 0 })
                        }
                        Err(err) => {
                            tracing::error!(
                                signal = %sig,
                                project_id = %pid,
                                error = %err,
                                "Home could not read signal; returning empty."
                            );
                            json!({ "items": [], "count": 0 })
                        }
                    }
                });
                (signal.clone(), handle)
            })
            .collect();

        // Execute parts and totals concurrently; propagate any permission or DB error.
        let parts_futs = parts.iter().map(|part| {
            let service = &service;
            let project_id = &project_id;
            let project_props = &project_props;
            let owners = owners.as_ref();
            async move {
                let val =
                    read_home_overview_part_pg(service, part, project_id, project_props, owners)
                        .await
                        .map_err(map_db_error)?;
                Ok::<(String, Value), PlatformError>((part.clone(), val))
            }
        });
        let totals_futs = totals.iter().map(|total| {
            let service = &service;
            let project_id = &project_id;
            let project_props = &project_props;
            async move {
                let count = read_home_overview_total_pg(service, total, project_id, project_props)
                    .await
                    .map_err(map_db_error)?;
                Ok::<(String, u64), PlatformError>((total.clone(), count))
            }
        });

        let (part_results, total_results) = tokio::try_join!(
            futures::future::try_join_all(parts_futs),
            futures::future::try_join_all(totals_futs),
        )?;

        for (part, val) in part_results {
            out.insert(part, val);
        }
        for (total, count) in total_results {
            out.insert(total, json!(count));
        }

        // Wait for signals up to the grace period when parts/totals were also requested,
        // or wait fully when only signals were requested.
        let deadline = has_core.then(|| {
            tokio::time::Instant::now() + Duration::from_millis(HOME_OVERVIEW_SIGNAL_GRACE_MS)
        });
        for (signal, mut handle) in signal_handles {
            let val = match deadline {
                Some(dl) => match tokio::time::timeout_at(dl, &mut handle).await {
                    Ok(Ok(v)) => v,
                    Ok(Err(_)) => json!({ "items": [], "count": 0 }),
                    Err(_) => {
                        handle.abort();
                        json!({ "items": [], "count": 0, "isLate": true })
                    }
                },
                None => handle
                    .await
                    .unwrap_or_else(|_| json!({ "items": [], "count": 0 })),
            };
            out.insert(signal, val);
        }

        return Ok(Json(Value::Object(out)));
    }

    // In-memory store fallback for unit tests without PostgreSQL.
    for part in parts {
        let (items, count) = match part.as_str() {
            "ongoingMaintenance" => {
                let items = state.store.list_scheduled_maintenances(&project_id).await?;
                let ongoing: Vec<_> = items
                    .into_iter()
                    .filter(|m| m.current_state_name.eq_ignore_ascii_case("Ongoing"))
                    .collect();
                let count = ongoing.len() as i64;
                let list: Vec<Value> = ongoing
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
                    .filter(|s| matches!(s.status, SloStatus::AtRisk | SloStatus::BudgetExhausted))
                    .collect();
                let count = matching.len() as i64;
                let items: Vec<Value> = matching
                    .into_iter()
                    .take(HOME_ATTENTION_LIST_LIMIT)
                    .map(|s| json!({ "_id": s.id, "name": s.name, "sloStatus": s.status }))
                    .collect();
                (items, count)
            }
            _ => (Vec::new(), 0),
        };
        out.insert(part, json!({ "items": items, "count": count }));
    }

    for total in totals {
        let count: i64 = match total.as_str() {
            "totalSlos" => state.store.list_slos(&project_id).await?.len() as i64,
            _ => 0,
        };
        out.insert(total, json!(count));
    }

    for signal in signals {
        let val = match signal.as_str() {
            "openSecurityCases" => {
                let cases = state.store.list_security_cases(&project_id).await?;
                let count = cases.len() as i64;
                let items: Vec<Value> = cases
                    .into_iter()
                    .take(HOME_ATTENTION_LIST_LIMIT)
                    .map(|c| json!({ "_id": c.id, "title": c.title }))
                    .collect();
                json!({ "items": items, "count": count })
            }
            _ => json!({ "items": [], "count": 0 }),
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
