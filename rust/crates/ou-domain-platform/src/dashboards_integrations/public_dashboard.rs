mod queries;

pub(super) use queries::*;

use super::*;
use crate::file_response::cached_image_response;
use crate::public_dashboard::{
    build_public_component_summaries, build_slo_history_policy,
    collect_dashboard_variable_attribute_keys, collect_public_dashboard_metrics_used,
    extract_drawn_data_source_widgets, format_public_slo_record, get_drawn_view_config,
    parse_dashboard_theme, sanitize_public_dashboard_view_config, select_public_resource_widget,
    SloWidgetTarget, PUBLIC_RESOURCE_NOT_ON_DASHBOARD_MESSAGE,
};
use crate::public_dashboard_lists::{
    build_policy as build_resource_list_policy, find_public_dashboard_resource, keep_to_states,
    read_drawn_variables, read_list as read_resource_list, read_telemetry_list, resolved_state_ids,
    resource_scope_attributes, ResourceListPolicy, ResourceStore, SloTarget, TelemetryStore,
    DASHBOARD_WIDGET_SORT_REQUEST_FIELD,
};
use crate::public_dashboard_metrics::{
    build_public_metrics_aggregate_request, execute_public_metrics_aggregate,
    resolve_attribute_value_scope,
};
use crate::public_dashboard_promql::{
    interpolate_promql_variables, resolve_public_promql_variables,
    resolve_public_slo_history_variables, shape_promql_time_series_result,
    ValidatedDashboardVariable,
};
use crate::request_transport::is_https_request;
use crate::state::{
    verify_and_upgrade_master_password, DashboardRecord, DataSourceQueryRequest, ImageOwner,
    PlatformDomainState, StoredFile,
};
use crate::{
    ip_allowlist_allows, limit_password_attempts, limit_public_dashboard, PlatformError,
    RequestHeaders,
};
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ou_base_api::extract_cookie_value;
use ou_crypto::{sign_hs256_jwt, verify_hs256_jwt};
use ou_db_ch::{parse_datetime_value, wire_value_to_f64, ChParamType, QuerySettings, Statement};
use ou_security::{PublicDashboardRateLimit, PublicDashboardRateLimitBucket};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Dashboard Handlers
// ============================================================================

/// `DASHBOARD_MASTER_PASSWORD_COOKIE_IDENTIFIER`.
pub(super) const DASHBOARD_MASTER_PASSWORD_COOKIE: &str = "dashboard-master-password";
/// `CookieName.DashboardPrivateUserToken` prefix.
pub(super) const DASHBOARD_PRIVATE_USER_TOKEN_COOKIE_PREFIX: &str = "dashboard-private-user-token-";
/// `JsonWebTokenPurpose.DashboardPrivateUserSession`.
pub(super) const DASHBOARD_PRIVATE_USER_SESSION_PURPOSE: &str = "dashboard-private-user-session";
/// `DASHBOARD_MASTER_PASSWORD_COOKIE_MAX_AGE_IN_DAYS` (7), in seconds.
pub(super) const DASHBOARD_MASTER_PASSWORD_COOKIE_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;
/// `DASHBOARD_MASTER_PASSWORD_REQUIRED_MESSAGE`.
pub(super) const DASHBOARD_MASTER_PASSWORD_REQUIRED: &str = "Master password required";
/// `DASHBOARD_MASTER_PASSWORD_INVALID_MESSAGE`.
pub(super) const DASHBOARD_MASTER_PASSWORD_INVALID: &str =
    "Invalid master password. Please try again.";
/// `DASHBOARD_SIGN_IN_REQUIRED_MESSAGE`.
pub(super) const DASHBOARD_SIGN_IN_REQUIRED: &str = "Sign in to view this dashboard.";
/// `PUBLIC_DASHBOARD_NOT_AVAILABLE_MESSAGE`.
pub(super) const PUBLIC_DASHBOARD_NOT_AVAILABLE: &str = "This dashboard is not available.";
/// `PUBLIC_DASHBOARD_DEFAULT_DESCRIPTION`.
pub(super) const PUBLIC_DASHBOARD_DEFAULT_DESCRIPTION: &str =
    "View dashboard metrics and insights.";
/// Public image `Cache-Control` (`DASHBOARD_IMAGE_MAX_AGE_SECONDS = 300`).
pub(super) const PUBLIC_DASHBOARD_IMAGE_CACHE_CONTROL: &str = "public, max-age=300";
/// Private image `Cache-Control` for password/sign-in/project-scoped dashboards.
pub(super) const PRIVATE_DASHBOARD_IMAGE_CACHE_CONTROL: &str = "private, max-age=300";

/// The address of the private user signed in to this dashboard on this request
/// (`DashboardPrivateUserSessionService.findSignedInSessionOnRequest`), `None` when no one is:
/// the dashboard's own cookie, and the session it names read live - neither ended nor expired,
/// its user still the dashboard's, and its sign-in still counting (`addSignInRule`): one by a
/// single sign-on provider while that provider is on and vouches for it, one by a password
/// while the dashboard does not require single sign-on.
pub(super) async fn find_signed_in_dashboard_private_user_email(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    dash: &DashboardRecord,
) -> Result<Option<String>, PlatformError> {
    let cookie_name = format!("{DASHBOARD_PRIVATE_USER_TOKEN_COOKIE_PREFIX}{}", dash.id);
    let Some(token) = extract_cookie_value(headers, &cookie_name) else {
        return Ok(None);
    };
    let Ok(claims) = verify_hs256_jwt::<Value>(&token, &state.config.token_signing_key) else {
        return Ok(None);
    };
    let claim = |name: &str| claims.get(name).and_then(Value::as_str);
    let now = state.config.now();
    let is_live = claims
        .get("exp")
        .and_then(Value::as_i64)
        .is_some_and(|exp| exp > now.timestamp());
    if claim("purpose") != Some(DASHBOARD_PRIVATE_USER_SESSION_PURPOSE)
        || !is_live
        || !claim("dashboardId").is_some_and(|id| id.eq_ignore_ascii_case(&dash.id))
    {
        return Ok(None);
    }
    let id = |text: Option<&str>| text.and_then(|text| Uuid::parse_str(text).ok());
    let (Some(dash_uuid), Some(user_uuid), Some(session_uuid)) = (
        id(Some(&dash.id)),
        id(claim("userId")),
        id(claim("sessionId")),
    ) else {
        return Ok(None);
    };
    if let Some(pool) = state.store.pg_pool() {
        let email: Option<String> = sqlx::query_scalar(
            r#"SELECT LOWER(TRIM(u."email"))
               FROM "DashboardPrivateUserSession" s
               INNER JOIN "DashboardPrivateUser" u
                 ON u."_id" = s."dashboardPrivateUserId"
               LEFT JOIN "DashboardSSO" sso
                 ON sso."_id" = s."dashboardSsoId"
               LEFT JOIN "DashboardOIDC" oidc
                 ON oidc."_id" = s."dashboardOidcId"
               WHERE s."_id" = $1
                 AND s."dashboardId" = $2
                 AND s."dashboardPrivateUserId" = $3
                 AND s."deletedAt" IS NULL
                 AND u."dashboardId" = $2
                 AND u."deletedAt" IS NULL
                 AND s."isRevoked" = false
                 AND s."refreshTokenExpiresAt" > $4
                 AND COALESCE(s."additionalInfo"->>'oneuptimePrivateUserSessionPurpose', '') <> 'login-code'
                 AND (
                     (NOT $5 AND s."dashboardSsoId" IS NULL AND s."dashboardOidcId" IS NULL)
                     OR (
                         sso."dashboardId" = s."dashboardId"
                         AND sso."isEnabled" = true
                         AND sso."deletedAt" IS NULL
                         AND (sso."signInsEndedAt" IS NULL OR sso."signInsEndedAt" < s."createdAt")
                     )
                     OR (
                         oidc."dashboardId" = s."dashboardId"
                         AND oidc."isEnabled" = true
                         AND oidc."deletedAt" IS NULL
                         AND (oidc."signInsEndedAt" IS NULL OR oidc."signInsEndedAt" < s."createdAt")
                     )
                 )
               LIMIT 1"#,
        )
        .bind(session_uuid)
        .bind(dash_uuid)
        .bind(user_uuid)
        .bind(now)
        .bind(dash.require_sso_for_login)
        .fetch_optional(pool)
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?;
        return Ok(email);
    }
    Ok(claim("email")
        .map(|email| email.trim().to_ascii_lowercase())
        .filter(|email| !email.is_empty()))
}

/// What a dashboard's public link answers one visitor (`PublicDashboardAccess`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PublicDashboardAccess {
    /// Nobody: the dashboard is shared only with its project, archived, of a blocked
    /// project, or not there. All four read the same, a member of the project included.
    NotFound,
    /// Public, but its IP allow list does not name the visitor's address.
    Forbidden(String),
    /// Only people who sign in, and the visitor holds no live session on it.
    SignInRequired,
    /// Behind a password the visitor has not entered, or that was never set.
    PasswordRequired,
    /// The visitor may view it.
    Granted,
}

/// Whether the link asks its visitors for the master password
/// (`isDashboardMasterPasswordRequired`): one that asks them to sign in never does.
pub(super) fn is_dashboard_master_password_required(dash: &DashboardRecord) -> bool {
    dash.enable_master_password && !dash.require_sign_in
}

/// Decides what the public link answers (`PublicDashboardAccessPolicy.decide`): the visitor's
/// address, whether they are signed in, and whether they have entered the password are asked
/// for only where the dashboard asks for them.
pub(super) fn decide_public_access(
    dash: Option<&DashboardRecord>,
    client_ip: Option<&str>,
    is_signed_in: bool,
    holds_password: impl FnOnce() -> bool,
) -> PublicDashboardAccess {
    let Some(dash) =
        dash.filter(|dash| dash.is_public && !dash.is_archived && !dash.is_project_blocked)
    else {
        return PublicDashboardAccess::NotFound;
    };
    if !ip_allowlist_allows(&dash.ip_whitelist, client_ip) {
        return PublicDashboardAccess::Forbidden(match client_ip {
            Some(ip) => {
                format!("Your IP address {ip} is blocked from accessing this dashboard.")
            }
            None => "Unable to verify IP address for dashboard access.".to_string(),
        });
    }
    if dash.require_sign_in {
        return if is_signed_in {
            PublicDashboardAccess::Granted
        } else {
            PublicDashboardAccess::SignInRequired
        };
    }
    if is_dashboard_master_password_required(dash)
        && (dash.master_password.is_none() || !holds_password())
    {
        return PublicDashboardAccess::PasswordRequired;
    }
    PublicDashboardAccess::Granted
}

/// What the public link answers the visitor making this request (`getPublicAccess`), and the
/// address they are signed in with, if they are.
pub(super) async fn public_dashboard_access(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    dash: Option<&DashboardRecord>,
) -> Result<(PublicDashboardAccess, Option<String>), PlatformError> {
    let signed_in_as = match dash {
        Some(dash) if dash.require_sign_in && dash.is_public && !dash.is_archived => {
            find_signed_in_dashboard_private_user_email(state, headers, dash).await?
        }
        _ => None,
    };
    let access = decide_public_access(dash, headers.client_ip(), signed_in_as.is_some(), || {
        dash.is_some_and(|dash| {
            has_valid_dashboard_master_password_cookie(state, headers, &dash.id)
        })
    });
    Ok((access, signed_in_as))
}

/// What the public link shows every visitor (`getPublicAccessForEveryone`): decided for one
/// nothing is known about.
pub(super) fn public_dashboard_access_for_everyone(
    dash: Option<&DashboardRecord>,
) -> PublicDashboardAccess {
    decide_public_access(dash, None, false, || false)
}

/// Whether any cache may keep what the dashboard shows: every visitor sees it.
pub(super) fn is_dashboard_open_to_everyone(dash: &DashboardRecord) -> bool {
    public_dashboard_access_for_everyone(Some(dash)) == PublicDashboardAccess::Granted
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DashboardMasterPasswordClaims {
    pub(super) dashboard_id: String,
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) exp: i64,
}

pub(super) fn dashboard_master_password_cookie_name(dashboard_id: &str) -> String {
    format!("{DASHBOARD_MASTER_PASSWORD_COOKIE}-{dashboard_id}")
}

pub(super) fn has_valid_dashboard_master_password_cookie(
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

pub(super) fn dashboard_not_found() -> PlatformError {
    PlatformError::NotFound("Dashboard not found".to_string())
}

/// The dashboard a public route names by its ID or its custom domain, `None` for an ID no
/// dashboard has: the link's decision answers that one as it answers a private dashboard's.
/// A domain that is no dashboard's, and what is no ID at all, are not found.
pub(super) async fn dashboard_of_link(
    state: &PlatformDomainState,
    id_or_domain: &str,
) -> Result<Option<DashboardRecord>, PlatformError> {
    let dash = state.store.find_dashboard(id_or_domain).await?;
    if dash.is_none() && Uuid::parse_str(id_or_domain.trim()).is_err() {
        return Err(dashboard_not_found());
    }
    Ok(dash)
}

/// Resolves a dashboard for the visitor its content is sent to (`DashboardService.hasReadAccess`:
/// `/overview`, `/view-config`, `/resource-list`, `/slo-history-aggregate`,
/// `/attribute-values`, `/metric-types`, `/metrics-aggregate`, `/promql-query`, `/logo` and
/// `/dark-theme-logo`): only one the link lets in, and refused with the link's reason. No
/// OneUptime account is asked about: a dashboard that is not shared has no public link.
pub(super) async fn resolve_dashboard_read_access(
    state: &PlatformDomainState,
    id_or_domain: &str,
    headers: &RequestHeaders,
) -> Result<DashboardRecord, PlatformError> {
    let dash = dashboard_of_link(state, id_or_domain).await?;
    let (access, _) = public_dashboard_access(state, headers, dash.as_ref()).await?;
    let refused = |message: &str| Err(PlatformError::NotAuthenticated(message.to_string()));
    match (access, dash) {
        (PublicDashboardAccess::Granted, Some(dash)) => Ok(dash),
        (PublicDashboardAccess::Forbidden(message), _) => Err(PlatformError::Forbidden(message)),
        (PublicDashboardAccess::SignInRequired, _) => refused(DASHBOARD_SIGN_IN_REQUIRED),
        (PublicDashboardAccess::PasswordRequired, _) => refused(DASHBOARD_MASTER_PASSWORD_REQUIRED),
        (PublicDashboardAccess::NotFound | PublicDashboardAccess::Granted, _) => {
            refused(PUBLIC_DASHBOARD_NOT_AVAILABLE)
        }
    }
}

pub(super) fn parse_optional_json_object(
    body: &Bytes,
) -> Result<Map<String, Value>, PlatformError> {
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

pub(super) fn is_images_by_route_request(body: &Map<String, Value>) -> bool {
    body.get("images").and_then(Value::as_str) == Some("routes")
}

pub(super) fn image_as_base64_json(image: Option<&StoredFile>) -> Value {
    let Some(image) = image else {
        return Value::Null;
    };
    let file_type = if image.file_type.is_empty() {
        "image/png"
    } else {
        &image.file_type
    };
    json!({
        "file": BASE64_STANDARD.encode(&image.bytes),
        "fileType": file_type,
    })
}

pub(super) async fn dashboard_seo(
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
    let dash = dashboard_of_link(&state, &id_or_domain).await?;
    let access = public_dashboard_access_for_everyone(dash.as_ref());
    let dash = dash
        .filter(|_| access != PublicDashboardAccess::NotFound)
        .ok_or_else(dashboard_not_found)?;
    let mut seo = Map::from_iter([
        ("_id".to_string(), json!(dash.id)),
        ("id".to_string(), json!(dash.id)),
        ("isPublic".to_string(), json!(dash.is_public)),
        ("title".to_string(), json!("Dashboard")),
        (
            "description".to_string(),
            json!(PUBLIC_DASHBOARD_DEFAULT_DESCRIPTION),
        ),
    ]);
    // The page's head is rendered once for whoever loads it, so it says only what the link
    // shows every visitor: behind an IP allow list nothing of the dashboard, behind a password
    // or a sign-in what those pages show.
    if !matches!(access, PublicDashboardAccess::Forbidden(_)) {
        let title = [&dash.page_title, &dash.name]
            .into_iter()
            .find(|title| !title.trim().is_empty());
        if let Some(title) = title {
            seo.insert("title".to_string(), json!(title));
        }
        seo.insert(
            "theme".to_string(),
            json!(parse_dashboard_theme(dash.theme.as_deref())),
        );
    }
    if access == PublicDashboardAccess::Granted {
        let description = [&dash.page_description, &dash.description]
            .into_iter()
            .find(|description| !description.trim().is_empty());
        if let Some(description) = description {
            seo.insert("description".to_string(), json!(description));
        }
    }
    Ok(Json(Value::Object(seo)))
}

pub(super) async fn dashboard_asset_inner(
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
        resolve_dashboard_favicon_access(state, id_or_domain, headers).await?
    };
    let mut images = state
        .store
        .images_of(ImageOwner::Dashboard, &dash.id, &[key])
        .await?;
    let image = images
        .remove(key)
        .ok_or_else(|| PlatformError::NotFound(format!("Dashboard asset {key} not found.")))?;
    let cache_control = if is_dashboard_open_to_everyone(&dash) {
        PUBLIC_DASHBOARD_IMAGE_CACHE_CONTROL
    } else {
        PRIVATE_DASHBOARD_IMAGE_CACHE_CONTROL
    };
    Ok(cached_image_response(
        image.bytes,
        Some(&image.file_type),
        default_content_type,
        cache_control,
        headers,
    ))
}

/// The dashboard whose favicon the visitor may have (`checkFaviconAccess`): its password
/// prompt and its sign-in page show it too, but not to an address the IP allow list refuses.
pub(super) async fn resolve_dashboard_favicon_access(
    state: &PlatformDomainState,
    id_or_domain: &str,
    headers: &RequestHeaders,
) -> Result<DashboardRecord, PlatformError> {
    let dash = dashboard_of_link(state, id_or_domain).await?;
    match (
        public_dashboard_access(state, headers, dash.as_ref())
            .await?
            .0,
        dash,
    ) {
        (PublicDashboardAccess::Forbidden(message), _) => Err(PlatformError::Forbidden(message)),
        (PublicDashboardAccess::NotFound, _) | (_, None) => Err(PlatformError::NotAuthenticated(
            PUBLIC_DASHBOARD_NOT_AVAILABLE.to_string(),
        )),
        (_, Some(dash)) => Ok(dash),
    }
}

pub(super) async fn dashboard_favicon(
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

pub(super) async fn dashboard_logo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    dashboard_asset_inner(&state, &headers, &id_or_domain, "logo", "image/png", true).await
}

pub(super) async fn dashboard_dark_logo(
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

pub(super) async fn dashboard_overview(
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

pub(super) async fn dashboard_domain_lookup(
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
    let dash = dashboard_of_link(&state, domain)
        .await?
        .filter(|dash| {
            public_dashboard_access_for_everyone(Some(dash)) != PublicDashboardAccess::NotFound
        })
        .ok_or_else(dashboard_not_found)?;
    Ok(Json(json!({ "dashboardId": dash.id, "domain": domain })))
}

pub(super) async fn dashboard_metadata(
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
    let dash = dashboard_of_link(&state, &dashboard_id).await?;
    let (access, signed_in_as) = public_dashboard_access(&state, &headers, dash.as_ref()).await?;
    let dash = match (&access, dash) {
        (PublicDashboardAccess::Forbidden(message), _) => {
            return Err(PlatformError::Forbidden(message.clone()))
        }
        (PublicDashboardAccess::NotFound, _) | (_, None) => return Err(dashboard_not_found()),
        (_, Some(dash)) => dash,
    };
    let is_unlocked = access == PublicDashboardAccess::Granted;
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
        Value::Bool(is_dashboard_master_password_required(&dash)),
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
        let shown: &[&str] = if is_unlocked {
            &["favicon", "logo"]
        } else {
            &["favicon"]
        };
        let images = state
            .store
            .images_of(ImageOwner::Dashboard, &dash.id, shown)
            .await?;
        out.insert(
            "faviconFile".to_string(),
            image_as_base64_json(images.get("favicon")),
        );
        out.insert(
            "logoFile".to_string(),
            image_as_base64_json(images.get("logo")),
        );
    }

    Ok(Json(Value::Object(out)))
}

pub(super) async fn dashboard_view_config(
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
        let images = state
            .store
            .images_of(
                ImageOwner::Dashboard,
                &dash.id,
                &["logo", "dark-theme-logo"],
            )
            .await?;
        out.insert(
            "logoFile".to_string(),
            image_as_base64_json(images.get("logo")),
        );
        out.insert(
            "darkThemeLogoFile".to_string(),
            image_as_base64_json(images.get("dark-theme-logo")),
        );
    }
    out.insert(
        "dashboardViewConfig".to_string(),
        public_view_config.unwrap_or(Value::Null),
    );

    Ok(Json(Value::Object(out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_router;
    use crate::caller::PlatformAuth;
    use crate::pg_store::PgPlatformStore;
    use crate::public_dashboard::PROJECT_METRICS_DATA_SOURCE_ID;
    use crate::state::{
        InMemoryPlatformStore, SliType, SloMultiMonitorMode, SloRecord, SloStatus, SloWindowType,
    };
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use chrono::Utc;
    use http_body_util::BodyExt;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver};
    use std::collections::BTreeMap;
    use tower::ServiceExt;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    #[test]
    fn public_metrics_aggregate_request_validates_types_and_intervals() -> TestResult {
        let now = Utc::now();
        let drawn = json!({
            "components": [{
                "componentId": Uuid::new_v4().to_string(),
                "componentType": "Chart",
                "arguments": {
                    "metricQueryConfig": {
                        "metricQueryData": {
                            "filterData": { "metricName": "cpu.usage" }
                        }
                    }
                }
            }]
        });
        for (agg_type, interval) in [
            ("Sum", Some("1m")),
            ("min", Some("5m")),
            ("Max", Some("15m")),
            ("count", Some("1h")),
            ("Avg", Some("1d")),
            ("P95", None),
        ] {
            let mut body = Map::new();
            body.insert("query".into(), json!({ "name": "cpu.usage" }));
            body.insert("aggregationType".into(), json!(agg_type));
            if let Some(iv) = interval {
                body.insert("aggregationInterval".into(), json!(iv));
            }
            body.insert(
                "startTimestamp".into(),
                json!((now - chrono::Duration::hours(1)).to_rfc3339()),
            );
            body.insert("endTimestamp".into(), json!(now.to_rfc3339()));
            let req = build_public_metrics_aggregate_request(&drawn, "proj-1", &body, now)?;
            assert_eq!(req.aggregate_column_name, "value");
            assert_eq!(req.aggregation_timestamp_column_name, "time");
        }
        Ok(())
    }

    #[tokio::test]
    async fn live_pg_and_in_memory_resolve_public_slo_target_and_metric_types() -> TestResult {
        let project_id = Uuid::new_v4();
        let slo_a = Uuid::new_v4();
        let slo_b = Uuid::new_v4();
        let slo_dup1 = Uuid::new_v4();
        let slo_dup2 = Uuid::new_v4();

        // 1. In-memory resolve_public_slo_target_id: pinned, unique, duplicate 400, missing 404
        let mem = Arc::new(InMemoryPlatformStore::new());
        let mk_slo = |id: Uuid, name: &str| SloRecord {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: name.into(),
            target_percentage: 99.9,
            window_type: SloWindowType::Rolling,
            window_days: Some(30),
            timezone: Some("UTC".into()),
            multi_monitor_mode: SloMultiMonitorMode::AnyDown,
            monitor_ids: Vec::new(),
            monitor_names: BTreeMap::new(),
            downtime_status_ids: Vec::new(),
            monitor_timelines: Vec::new(),
            monitor_first_measured_at: BTreeMap::new(),
            event_buckets: Vec::new(),
            metric_query_config: None,
            status: SloStatus::Healthy,
            sli_type: SliType::MonitorUptime,
            at_risk_threshold_percentage: 25.0,
            active_policy_tier_id: None,
            active_policy_tier_name: None,
            deployments_allowed: true,
            deployments_frozen_at: None,
        };
        mem.seed_slo(mk_slo(slo_a, "Checkout SLO"));
        mem.seed_slo(mk_slo(slo_dup1, "Dup SLO"));
        mem.seed_slo(mk_slo(slo_dup2, "Dup SLO"));
        let base_mem = PlatformDomainState::in_memory();
        let mem_state = PlatformDomainState {
            store: Arc::clone(&mem) as Arc<dyn crate::state::PlatformStore>,
            ..base_mem
        };
        assert_eq!(
            resolve_public_slo_target_id(
                &mem_state,
                &project_id.to_string(),
                &SloWidgetTarget::Pinned(slo_a)
            )
            .await?,
            slo_a.to_string()
        );
        assert_eq!(
            resolve_public_slo_target_id(
                &mem_state,
                &project_id.to_string(),
                &SloWidgetTarget::Selected("Checkout SLO".into())
            )
            .await?,
            slo_a.to_string()
        );
        assert!(matches!(
            resolve_public_slo_target_id(
                &mem_state,
                &project_id.to_string(),
                &SloWidgetTarget::Selected("Dup SLO".into())
            )
            .await,
            Err(PlatformError::BadData(_))
        ));
        assert!(matches!(
            resolve_public_slo_target_id(
                &mem_state,
                &project_id.to_string(),
                &SloWidgetTarget::Selected("Ghost".into())
            )
            .await,
            Err(PlatformError::NotFound(_))
        ));

        // 2. Live PG resolve_public_slo_target_id + public dashboard metric-types endpoint!
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'PubDash Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("pd-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        for (id, name, slug) in [
            (slo_a, "API Availability", "api-avail"),
            (slo_b, "Dup PG SLO", "dup-pg-1"),
            (slo_dup1, "Dup PG SLO", "dup-pg-2"),
        ] {
            sqlx::query(
                r#"INSERT INTO "ServiceLevelObjective"
                     ("_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage",
                      "windowType", "windowDays", "multiMonitorMode", "sloStatus", "isEnabled",
                      "isArchived", "atRiskThresholdPercentage", "deploymentsAllowed")
                   VALUES ($1, 1, $2, $3, $4, 'Monitor Uptime', 99.9, 'Rolling', 30, 'AnyDown',
                           'Healthy', TRUE, FALSE, 25.0, TRUE)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(name)
            .bind(slug)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "MetricType" ("_id", "version", "projectId", "name", "unit", "isMonotonic")
               VALUES ($1, 1, $2, 'http_requests_total', '1', TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&pool)
        .await?;

        let dash_id = Uuid::new_v4();
        let view_config = json!({
            "components": [{
                "componentType": "Chart",
                "id": "w1",
                "arguments": {
                    "metricQueryConfig": {
                        "metricQueryData": {
                            "filterData": { "metricName": "http_requests_total" }
                        }
                    }
                }
            }]
        });
        sqlx::query(
            r#"INSERT INTO "Dashboard"
                 ("_id", "version", "projectId", "name", "slug", "isPublicDashboard", "dashboardViewConfig")
               VALUES ($1, 1, $2, 'Public Metrics', 'public-metrics', TRUE, $3)"#,
        )
        .bind(dash_id)
        .bind(project_id)
        .bind(&view_config)
        .execute(&pool)
        .await?;

        let base_pg = PlatformDomainState::in_memory();
        let pg_store = PgPlatformStore::new(pool.clone(), &base_pg.config);
        let pg_state = Arc::new(PlatformDomainState {
            store: Arc::new(pg_store),
            ..base_pg
        });

        assert_eq!(
            resolve_public_slo_target_id(
                &pg_state,
                &project_id.to_string(),
                &SloWidgetTarget::Selected("API Availability".into())
            )
            .await?,
            slo_a.to_string()
        );
        assert!(matches!(
            resolve_public_slo_target_id(
                &pg_state,
                &project_id.to_string(),
                &SloWidgetTarget::Selected("Dup PG SLO".into())
            )
            .await,
            Err(PlatformError::BadData(_))
        ));
        assert!(matches!(
            resolve_public_slo_target_id(
                &pg_state,
                &project_id.to_string(),
                &SloWidgetTarget::Selected("Missing PG".into())
            )
            .await,
            Err(PlatformError::NotFound(_))
        ));

        let app = build_router(
            pg_state,
            PlatformAuth::new(Arc::new(InMemoryAuthResolver::default()) as Arc<dyn AuthResolver>),
        );
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/dashboard/metric-types/{dash_id}"))
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))?;
        let resp = app.oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(body["metricTypes"][0]["name"], json!("http_requests_total"));
        Ok(())
    }

    #[tokio::test]
    async fn public_dashboard_assets_promql_slo_resources_and_clickhouse_slo_history_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mem = Arc::new(InMemoryPlatformStore::new());
        let project_id = Uuid::new_v4().to_string();
        let dash_id = Uuid::new_v4().to_string();
        let slo_id = Uuid::new_v4();

        let mut assets = std::collections::BTreeMap::new();
        assets.insert("favicon".into(), vec![0x00, 0x00, 0x01, 0x00]);
        assets.insert("logo".into(), vec![0x89, 0x50, 0x4E, 0x47]);
        let mut stored_queries = std::collections::BTreeMap::new();
        stored_queries.insert("w-prom".into(), "up".into());

        let dash = DashboardRecord {
            id: dash_id.clone(),
            project_id: project_id.clone(),
            name: "Ops Dash".into(),
            is_public: true,
            assets,
            stored_promql_queries: stored_queries,
            ..DashboardRecord::default()
        };
        mem.seed_dashboard(dash.clone());
        mem.seed_slo(crate::state::SloRecord {
            id: slo_id.to_string(),
            project_id: project_id.clone(),
            name: "Checkout SLO".into(),
            sli_type: crate::state::SliType::MonitorUptime,
            target_percentage: 99.9,
            window_type: crate::state::SloWindowType::Rolling,
            window_days: Some(30),
            timezone: Some("UTC".into()),
            multi_monitor_mode: crate::state::SloMultiMonitorMode::AnyDown,
            monitor_ids: Vec::new(),
            monitor_names: std::collections::BTreeMap::new(),
            downtime_status_ids: Vec::new(),
            monitor_timelines: Vec::new(),
            monitor_first_measured_at: std::collections::BTreeMap::new(),
            event_buckets: Vec::new(),
            metric_query_config: None,
            status: crate::state::SloStatus::Healthy,
            at_risk_threshold_percentage: 25.0,
            active_policy_tier_id: None,
            active_policy_tier_name: None,
            deployments_allowed: true,
            deployments_frozen_at: None,
        });

        let base = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState {
            store: Arc::clone(&mem) as Arc<dyn crate::state::PlatformStore>,
            ..base
        });

        let anon = || RequestHeaders::anonymous(axum::http::HeaderMap::new());

        // 1. Assets: favicon, logo, missing dark logo, and IP-forbidden favicon
        let fav =
            dashboard_favicon(State(Arc::clone(&state)), anon(), Path(dash_id.clone())).await?;
        assert_eq!(fav.status(), StatusCode::OK);
        let logo = dashboard_logo(State(Arc::clone(&state)), anon(), Path(dash_id.clone())).await?;
        assert_eq!(logo.status(), StatusCode::OK);
        assert!(
            dashboard_dark_logo(State(Arc::clone(&state)), anon(), Path(dash_id.clone()))
                .await
                .is_err()
        );

        // IP-whitelisted dashboard refuses unlisted visitor favicon with 403
        let mut ip_dash = dash.clone();
        ip_dash.id = Uuid::new_v4().to_string();
        ip_dash.ip_whitelist = vec!["198.51.100.5".into()];
        mem.seed_dashboard(ip_dash.clone());
        let mut req_h = axum::http::HeaderMap::new();
        req_h.insert(
            axum::http::HeaderName::from_static("x-forwarded-for"),
            axum::http::HeaderValue::from_static("203.0.113.9"),
        );
        let forbidden = dashboard_favicon(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(req_h),
            Path(ip_dash.id.clone()),
        )
        .await;
        assert!(matches!(forbidden, Err(PlatformError::Forbidden(_))));

        // 2. PromQL query validation branches + valid stored query execution
        assert!(dashboard_promql_query(
            State(Arc::clone(&state)),
            anon(),
            Path(dash_id.clone()),
            Json(json!({})),
        )
        .await
        .is_err());
        assert!(dashboard_promql_query(
            State(Arc::clone(&state)),
            anon(),
            Path(dash_id.clone()),
            Json(json!({ "componentId": "w-prom", "queryIndex": -1 })),
        )
        .await
        .is_err());
        assert!(dashboard_promql_query(
            State(Arc::clone(&state)),
            anon(),
            Path(dash_id.clone()),
            Json(json!({
                "componentId": "w-prom",
                "startDate": "2026-06-02T00:00:00Z",
                "endDate": "2026-06-01T00:00:00Z"
            })),
        )
        .await
        .is_err());
        assert!(dashboard_promql_query(
            State(Arc::clone(&state)),
            anon(),
            Path(dash_id.clone()),
            Json(json!({ "componentId": "no-such-widget" })),
        )
        .await
        .is_err());
        let prom_ok = dashboard_promql_query(
            State(Arc::clone(&state)),
            anon(),
            Path(dash_id.clone()),
            Json(json!({
                "componentId": "w-prom",
                "startDate": "2026-06-01T00:00:00Z",
                "endDate": "2026-06-01T01:00:00Z"
            })),
        )
        .await?;
        assert_eq!(prom_ok.0["resultKind"], json!("TimeSeries"));

        // 3. in_memory_resource_rows across Pinned, Selected, slo-list, and other
        let mk_policy =
            |rt: &'static str, target: Option<crate::public_dashboard_lists::SloTarget>| {
                crate::public_dashboard_lists::ResourceListPolicy {
                    resource_type: rt,
                    component_type: rt.to_string(),
                    query: Map::new(),
                    select: Map::new(),
                    sort: Vec::new(),
                    limit: 10,
                    resolved_state_filter: None,
                    sort_choice: None,
                    slo_target: target,
                }
            };
        assert_eq!(
            in_memory_resource_rows(
                &state,
                &dash,
                &mk_policy(
                    "slo",
                    Some(crate::public_dashboard_lists::SloTarget::Pinned(slo_id))
                ),
            )
            .await?
            .len(),
            1
        );
        assert_eq!(
            in_memory_resource_rows(
                &state,
                &dash,
                &mk_policy(
                    "slo",
                    Some(crate::public_dashboard_lists::SloTarget::Selected(
                        "Checkout SLO".into(),
                    )),
                ),
            )
            .await?
            .len(),
            1
        );
        assert_eq!(
            in_memory_resource_rows(&state, &dash, &mk_policy("slo-list", None))
                .await?
                .len(),
            1
        );
        assert!(
            in_memory_resource_rows(&state, &dash, &mk_policy("incident-list", None))
                .await?
                .is_empty()
        );

        // 4. js_parse_int & collect_dashboard_filter_attribute_keys
        assert_eq!(js_parse_int("42px"), Some(42));
        assert_eq!(js_parse_int("nope"), None);
        let attr_keys = crate::public_dashboard_metrics::collect_dashboard_filter_attribute_keys(
            &json!({
                "components": [{
                    "componentType": "Chart",
                    "arguments": {
                        "filterData": { "attributes": { "service.name": "api", "__proto__": "x", "": "y" } },
                        "nested": [{ "attributeFilters": { "env": "prod" } }]
                    }
                }]
            }),
        );
        assert!(attr_keys.contains("service.name"));
        assert!(attr_keys.contains("env"));
        assert!(!attr_keys.contains("__proto__"));

        // 5. Public dashboard SEO, overview, metadata, view-config, and domain lookup
        let seo = dashboard_seo(State(Arc::clone(&state)), anon(), Path(dash_id.clone())).await?;
        assert_eq!(seo.0["title"], json!("Ops Dash"));
        let ov =
            dashboard_overview(State(Arc::clone(&state)), anon(), Path(dash_id.clone())).await?;
        assert!(ov.0.is_object());
        let meta = dashboard_metadata(
            State(Arc::clone(&state)),
            anon(),
            Path(dash_id.clone()),
            Bytes::new(),
        )
        .await?;
        assert!(meta.0.is_object());
        let vc = dashboard_view_config(
            State(Arc::clone(&state)),
            anon(),
            Path(dash_id.clone()),
            Bytes::new(),
        )
        .await?;
        assert!(vc.0.is_object());

        // 6. Live PG + ClickHouse dashboard_slo_history_aggregate with real SloHistory rows!
        if let (Some((_pg_db, pool)), Some((ch_db, ch_client))) = (
            ou_db_pg::testing::fresh_pool().await?,
            ou_db_ch::testing::fresh_clickhouse_tables(&["SloHistory"]).await?,
        ) {
            let pid = Uuid::new_v4();
            let did = Uuid::new_v4();
            let sid = Uuid::new_v4();
            let now = chrono::Utc::now();

            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
                   VALUES ($1, 1, 'SLO Hist Dash', $2, NOW(), NOW())"#,
            )
            .bind(pid)
            .bind(format!("shd-{}", pid.simple()))
            .execute(&pool)
            .await?;

            sqlx::query(
                r#"INSERT INTO "ServiceLevelObjective"
                     ("_id", "version", "projectId", "name", "slug", "targetPercentage", "windowDays", "windowType", "sliType", "sloStatus", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, 'Checkout SLO', $3, 99.9, 30, 'Rolling', 'Monitor Uptime', 'Healthy', NOW(), NOW())"#,
            )
            .bind(sid)
            .bind(pid)
            .bind(format!("shd-slo-{}", sid.simple()))
            .execute(&pool)
            .await?;

            let comp_id = Uuid::new_v4().to_string();
            let slo_view_cfg = json!({
                "_type": "DashboardViewConfig",
                "heightInDashboardUnits": 100,
                "components": [{
                    "_type": "DashboardComponent",
                    "componentId": comp_id,
                    "componentType": "Slo",
                    "widthInDashboardUnits": 6,
                    "heightInDashboardUnits": 6,
                    "topInDashboardUnits": 0,
                    "leftInDashboardUnits": 0,
                    "minHeightInDashboardUnits": 1,
                    "minWidthInDashboardUnits": 1,
                    "arguments": {
                        "serviceLevelObjectiveId": sid.to_string(),
                        "displayType": "Chart",
                        "sloMetric": "Sli"
                    }
                }]
            });
            sqlx::query(
                r#"INSERT INTO "Dashboard"
                     ("_id", "version", "projectId", "name", "slug", "isPublicDashboard", "dashboardViewConfig", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, 'SLO Public Dash', $3, true, $4, NOW(), NOW())"#,
            )
            .bind(did)
            .bind(pid)
            .bind(format!("shd-dash-{}", did.simple()))
            .bind(&slo_view_cfg)
            .execute(&pool)
            .await?;

            let bucket_ts = (now - chrono::Duration::minutes(15))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let ch_sql = format!(
                "INSERT INTO SloHistory (projectId, sloId, metricName, bucketStart, value, version, _id, createdAt) \
                 VALUES ('{pid}', '{sid}', 'sli.percent', toDateTime('{bucket_ts}'), 99.95, 1, toString(generateUUIDv4()), now())"
            );
            ch_client.execute(&ch_sql).await?;

            let mut ch_cfg = ou_db_ch::ClickHouseConfig::new(ch_db.server().base_url.clone());
            ch_cfg.database = ch_db.database().to_string();
            ch_cfg.username = ch_db.server().username.clone();
            ch_cfg.password = ch_db.server().password.clone();

            let cfg = crate::state::PlatformConfig {
                clickhouse: Some(ch_cfg),
                ..Default::default()
            };
            let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));
            let in_mem = PlatformDomainState::in_memory();
            let live_state = Arc::new(PlatformDomainState::with_components(
                cfg,
                pg_store,
                in_mem.data_source_executor.clone(),
                in_mem.oauth_provider.clone(),
                in_mem.health_probe.clone(),
            ));

            let body = json!({
                "componentId": comp_id,
                "aggregateBy": {
                    "startTimestamp": (now - chrono::Duration::hours(1)).to_rfc3339(),
                    "endTimestamp": (now + chrono::Duration::minutes(5)).to_rfc3339()
                }
            })
            .to_string();
            let hist_resp = dashboard_slo_history_aggregate(
                State(live_state),
                anon(),
                Path(did.to_string()),
                Bytes::from(body),
            )
            .await?;
            assert_eq!(hist_resp.0["data"].as_array().map(Vec::len), Some(1));
        }

        // 5. dashboard_promql_query validation, drawn widget, stored_promql_queries & variable interpolation
        let p_dash_id = Uuid::new_v4().to_string();
        let mut stored_q = std::collections::BTreeMap::new();
        stored_q.insert("legacy-w".to_string(), "up{env=\"$env\"}".to_string());
        mem.seed_dashboard(DashboardRecord {
            id: p_dash_id.clone(),
            project_id: dash.project_id.clone(),
            name: "PromQL Dash".into(),
            is_public: true,
            stored_promql_queries: stored_q,
            view_config: json!({
                "_type": "DashboardViewConfig",
                "variables": [
                    { "id": "v1", "name": "env", "type": "Custom List", "defaultValue": "prod" }
                ],
                "components": [
                    {
                        "_type": "DashboardComponent",
                        "componentId": "ds-w",
                        "componentType": "DataSourceChart",
                        "arguments": {
                            "queries": [
                                {
                                    "id": "q1",
                                    "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID,
                                    "query": "rate(http_requests_total[5m])"
                                }
                            ]
                        }
                    },
                    {
                        "_type": "DashboardComponent",
                        "componentId": "ds-val",
                        "componentType": "DataSourceValue",
                        "arguments": {
                            "query": {
                                "dataSourceId": PROJECT_METRICS_DATA_SOURCE_ID,
                                "query": "up{env=\"$env\"}"
                            }
                        }
                    }
                ]
            }),
            ..DashboardRecord::default()
        });
        let now_p = state.config.now();
        // Missing componentId, invalid queryIndex, invalid startDate/endDate, start>=end, missing widget
        for bad_prom in [
            json!({}),
            json!({ "componentId": "ds-w", "queryIndex": -1 }),
            json!({ "componentId": "ds-w", "startDate": "bad", "endDate": now_p.to_rfc3339() }),
            json!({ "componentId": "ds-w", "startDate": now_p.to_rfc3339(), "endDate": "bad" }),
            json!({ "componentId": "ds-w", "startDate": now_p.to_rfc3339(), "endDate": now_p.to_rfc3339() }),
            json!({ "componentId": "ds-w", "queryIndex": 5 }),
            json!({ "componentId": "unknown-w", "queryIndex": 0 }),
            json!({ "componentId": "unknown-w", "queryIndex": 1 }),
        ] {
            assert!(dashboard_promql_query(
                State(Arc::clone(&state)),
                anon(),
                Path(p_dash_id.clone()),
                Json(bad_prom),
            )
            .await
            .is_err());
        }
        // Valid calls: drawn widget with explicit window + legacy stored_promql_queries with default 1h window
        let ok_drawn = dashboard_promql_query(
            State(Arc::clone(&state)),
            anon(),
            Path(p_dash_id.clone()),
            Json(json!({
                "componentId": "ds-w",
                "queryIndex": 0,
                "startDate": (now_p - chrono::Duration::hours(1)).to_rfc3339(),
                "endDate": now_p.to_rfc3339()
            })),
        )
        .await?;
        assert!(ok_drawn.0.is_object());

        let ok_legacy = dashboard_promql_query(
            State(Arc::clone(&state)),
            anon(),
            Path(p_dash_id),
            Json(json!({ "componentId": "legacy-w" })),
        )
        .await?;
        assert!(ok_legacy.0.is_object());
        Ok(())
    }
}
