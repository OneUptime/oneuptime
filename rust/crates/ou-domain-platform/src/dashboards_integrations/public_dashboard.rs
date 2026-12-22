use super::*;
use crate::file_response::cached_image_response;
use crate::public_dashboard::{
    build_public_component_summaries, build_slo_history_policy,
    collect_dashboard_variable_attribute_keys, collect_public_dashboard_metrics_used,
    extract_drawn_data_source_widgets, format_public_slo_record, get_drawn_view_config,
    interpolate_dashboard_promql_variables, parse_dashboard_theme,
    resolve_dashboard_variable_selections, sanitize_public_dashboard_view_config,
    select_public_resource_widget, SloWidgetTarget, PUBLIC_RESOURCE_NOT_ON_DASHBOARD_MESSAGE,
};
use crate::public_dashboard_lists::{
    build_policy as build_resource_list_policy, find_public_dashboard_resource, keep_to_states,
    read_drawn_variables, read_list as read_resource_list, read_telemetry_list, resolved_state_ids,
    ResourceListPolicy, ResourceStore, SloTarget, TelemetryStore,
    DASHBOARD_WIDGET_SORT_REQUEST_FIELD,
};
use crate::request_transport::is_https_request;
use crate::state::{
    verify_and_upgrade_master_password, DashboardRecord, DataSourceQueryRequest,
    PlatformDomainState,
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

pub(super) fn dashboard_asset_as_base64_json(dash: &DashboardRecord, key: &str) -> Value {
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

pub(super) fn telemetry_type_table_and_ts_col(raw: Option<&str>) -> (&'static str, &'static str) {
    match raw.map(str::trim) {
        Some("Log") | Some("Logs") => ("LogItemV3", "time"),
        Some("Trace") | Some("Span") | Some("Spans") => ("SpanItemV3", "startTime"),
        Some("Exception") | Some("Exceptions") => ("ExceptionItemV3", "time"),
        Some("Profile") | Some("Profiles") => ("ProfileItemV3", "startTime"),
        _ => ("MetricItemV3", "time"),
    }
}

pub(super) async fn dashboard_attribute_values(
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
        stmt.push_sql(" AND retentionDate >= now() AND ");
        stmt.push_identifier(ts_col);
        stmt.push_sql(" >= ");
        stmt.push_param(
            ChParamType::DateTime,
            since.format("%Y-%m-%d %H:%M:%S").to_string(),
        );
        stmt.push_sql(" AND mapContains(attributes, ");
        stmt.push_param(ChParamType::String, attribute_key.to_string());
        stmt.push_sql(") ORDER BY val ASC LIMIT 500");

        let rows = ch
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
            .map_err(|err| {
                tracing::warn!(
                    error = %err,
                    dashboard_id = %dash.id,
                    attribute_key = %attribute_key,
                    "Failed to query ClickHouse attribute values for public dashboard."
                );
                PlatformError::Internal(
                    "Failed to query telemetry attribute values for public dashboard.".to_string(),
                )
            })?;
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

    Ok(Json(json!({ "values": values })))
}

pub(super) async fn dashboard_metric_types(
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

pub(super) fn parse_metric_aggregation_fn(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("Sum") | Some("sum") => "sum(value)",
        Some("Min") | Some("min") => "min(value)",
        Some("Max") | Some("max") => "max(value)",
        Some("Count") | Some("count") => "count()",
        _ => "avg(value)",
    }
}

pub(super) fn parse_metric_interval_sql(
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

pub(super) async fn dashboard_metrics_aggregate(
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
    let allowed_filter_keys = collect_dashboard_filter_attribute_keys(&drawn_view_config);
    if let Some(attrs) = query_obj.get("attributes").and_then(Value::as_object) {
        for key in attrs.keys() {
            if !allowed_filter_keys.contains(key) {
                return Err(PlatformError::BadData(
                    "This attribute is not part of this dashboard.".to_string(),
                ));
            }
        }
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
        stmt.push_sql(" AND retentionDate >= now() AND name = ");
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

        let rows = ch
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await
            .map_err(|err| {
                tracing::warn!(
                    error = %err,
                    dashboard_id = %dash.id,
                    metric = %requested_name,
                    "Failed to query MetricItemV3 from ClickHouse for public dashboard."
                );
                PlatformError::Internal(
                    "Failed to query metric data for public dashboard.".to_string(),
                )
            })?;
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

    Ok(Json(json!({
        "data": data_points,
        "truncated": false,
    })))
}

pub(super) async fn resolve_public_slo_target_id(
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

pub(super) async fn dashboard_slo_history_aggregate(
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
pub(super) async fn dashboard_promql_query(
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

    let mut result = state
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
            excluded_service_ids: None,
            series_labels: None,
        })
        .await
        .map_err(PlatformError::BadData)?;
    if result.result_kind.eq_ignore_ascii_case("Table") {
        let widget_args = find_drawn_component_arguments(&drawn_view_config, component_id);
        let requested_sort = body
            .get(DASHBOARD_WIDGET_SORT_REQUEST_FIELD)
            .or_else(|| body.get("sort"));
        shape_data_source_table_result(&mut result.result, widget_args, requested_sort);
    }
    Ok(Json(json!({
        "resultKind": result.result_kind,
        "result": result.result,
    })))
}

pub(super) async fn dashboard_master_password(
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
    if state.config.token_signing_key.trim().is_empty() {
        return Err(PlatformError::Internal(
            "Token signing key is not configured.".to_string(),
        ));
    }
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
pub(super) async fn dashboard_resource_list(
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
pub(super) fn read_list_page(raw_query: Option<&str>) -> Result<(Value, Value), PlatformError> {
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
pub(super) fn js_parse_int(text: &str) -> Option<i64> {
    ou_config::js::parse_int_i64(text)
}

/// A store without PostgreSQL (the test double) keeps the SLOs it was handed and no other
/// record a list widget shows: it lists those SLOs as the widget names them, and nothing else.
pub(super) async fn in_memory_resource_rows(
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

fn collect_object_keys_non_empty(val: &Value, out: &mut BTreeSet<String>) {
    if let Some(obj) = val.as_object() {
        for key in obj.keys() {
            if !key.is_empty() && key != "__proto__" {
                out.insert(key.clone());
            }
        }
    }
}

fn collect_metric_filter_attribute_keys_recursive(val: &Value, out: &mut BTreeSet<String>) {
    match val {
        Value::Array(items) => {
            for item in items {
                collect_metric_filter_attribute_keys_recursive(item, out);
            }
        }
        Value::Object(obj) => {
            if let Some(filter_data) = obj.get("filterData").and_then(Value::as_object) {
                if let Some(attrs) = filter_data.get("attributes") {
                    collect_object_keys_non_empty(attrs, out);
                }
            }
            if let Some(attr_filters) = obj.get("attributeFilters") {
                collect_object_keys_non_empty(attr_filters, out);
            }
            for (k, v) in obj {
                if k != "__proto__" {
                    collect_metric_filter_attribute_keys_recursive(v, out);
                }
            }
        }
        _ => {}
    }
}

/// Collects every attribute key a public dashboard's metric widgets or variables
/// are permitted to filter by (`DashboardAPI.collectDashboardFilterAttributeKeys`).
fn collect_dashboard_filter_attribute_keys(drawn_config: &Value) -> BTreeSet<String> {
    let mut keys = collect_dashboard_variable_attribute_keys(drawn_config);
    let Some(components) = drawn_config.get("components").and_then(Value::as_array) else {
        return keys;
    };
    for component in components {
        let comp_type = component
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if matches!(comp_type, "Chart" | "Value" | "Gauge" | "Table") {
            if let Some(args) = component.get("arguments") {
                collect_metric_filter_attribute_keys_recursive(args, &mut keys);
            }
        }
    }
    keys
}

fn find_drawn_component_arguments<'a>(
    drawn_config: &'a Value,
    component_id: &str,
) -> Option<&'a Map<String, Value>> {
    drawn_config
        .get("components")
        .and_then(Value::as_array)?
        .iter()
        .find(|component| {
            component
                .get("componentId")
                .or_else(|| component.get("id"))
                .and_then(Value::as_str)
                == Some(component_id)
        })
        .and_then(|component| component.get("arguments"))
        .and_then(Value::as_object)
}

fn parse_data_source_sort_choice(value: Option<&Value>) -> Option<(String, bool)> {
    let raw = value?.as_str()?;
    if raw.is_empty() || raw.len() > 256 {
        return None;
    }
    let sep = raw.rfind(':')?;
    if sep == 0 {
        return None;
    }
    let column = &raw[..sep];
    if column.trim().is_empty() {
        return None;
    }
    let direction = raw[sep + 1..].trim().to_ascii_lowercase();
    match direction.as_str() {
        "asc" => Some((column.to_string(), false)),
        "desc" => Some((column.to_string(), true)),
        _ => None,
    }
}

fn compare_natural_ci(a: &str, b: &str) -> Ordering {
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

fn cell_as_sort_text(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

fn parse_positive_max_rows(value: Option<&Value>) -> Option<usize> {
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
/// then `capDataSourceTableRows`) to a `DataSourceTable` answer.
fn shape_data_source_table_result(
    result: &mut Value,
    widget_args: Option<&Map<String, Value>>,
    requested_sort: Option<&Value>,
) {
    let Some(obj) = result.as_object_mut() else {
        return;
    };
    let column_keys: BTreeSet<String> = obj
        .get("columns")
        .and_then(Value::as_array)
        .map(|cols| {
            cols.iter()
                .filter_map(|c| {
                    c.get("key")
                        .or_else(|| c.get("name"))
                        .and_then(Value::as_str)
                        .or_else(|| c.as_str())
                        .map(String::from)
                })
                .collect()
        })
        .unwrap_or_default();

    let has_col = |choice: &Option<(String, bool)>| -> bool {
        choice
            .as_ref()
            .is_some_and(|(col, _)| column_keys.contains(col))
    };

    let requested = parse_data_source_sort_choice(requested_sort);
    let own = parse_data_source_sort_choice(widget_args.and_then(|args| args.get("sort")));
    let chosen_sort = if has_col(&requested) {
        requested
    } else if has_col(&own) {
        own
    } else {
        None
    };

    let Some(rows) = obj.get_mut("rows").and_then(Value::as_array_mut) else {
        return;
    };

    if let Some((column, descending)) = chosen_sort {
        rows.sort_by(|a, b| {
            let av = a.get(&column);
            let bv = b.get(&column);
            let a_missing = matches!(av, None | Some(Value::Null))
                || matches!(av, Some(Value::String(s)) if s.is_empty());
            let b_missing = matches!(bv, None | Some(Value::Null))
                || matches!(bv, Some(Value::String(s)) if s.is_empty());
            match (a_missing, b_missing) {
                (true, true) => return Ordering::Equal,
                (true, false) => return Ordering::Greater,
                (false, true) => return Ordering::Less,
                (false, false) => {}
            }
            let (Some(av), Some(bv)) = (av, bv) else {
                return Ordering::Equal;
            };
            let base = match (av.as_f64(), bv.as_f64()) {
                (Some(an), Some(bn)) if an.is_finite() && bn.is_finite() => an.total_cmp(&bn),
                _ => compare_natural_ci(&cell_as_sort_text(av), &cell_as_sort_text(bv)),
            };
            if descending {
                base.reverse()
            } else {
                base
            }
        });
    }

    if let Some(max_rows) =
        parse_positive_max_rows(widget_args.and_then(|args| args.get("maxRows")))
    {
        if rows.len() > max_rows {
            rows.truncate(max_rows);
        }
    }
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
    fn metric_aggregation_and_interval_sql_helpers_cover_all_variants() {
        assert_eq!(parse_metric_aggregation_fn(Some("Sum")), "sum(value)");
        assert_eq!(parse_metric_aggregation_fn(Some("min")), "min(value)");
        assert_eq!(parse_metric_aggregation_fn(Some("Max")), "max(value)");
        assert_eq!(parse_metric_aggregation_fn(Some("count")), "count()");
        assert_eq!(parse_metric_aggregation_fn(None), "avg(value)");

        let now = Utc::now();
        for (req, expected) in [
            (Some("1m"), "INTERVAL 1 MINUTE"),
            (Some("5m"), "INTERVAL 5 MINUTE"),
            (Some("15m"), "INTERVAL 15 MINUTE"),
            (Some("1h"), "INTERVAL 1 HOUR"),
            (Some("1d"), "INTERVAL 1 DAY"),
        ] {
            assert_eq!(
                parse_metric_interval_sql(now - chrono::Duration::hours(1), now, req),
                expected
            );
        }
        assert!(!parse_metric_interval_sql(now - chrono::Duration::days(60), now, None).is_empty());
        assert!(!parse_metric_interval_sql(now - chrono::Duration::hours(2), now, None).is_empty());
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

        // 4. js_parse_int & collect_metric_filter_attribute_keys_recursive
        assert_eq!(js_parse_int("42px"), Some(42));
        assert_eq!(js_parse_int("nope"), None);
        let mut attr_keys = std::collections::BTreeSet::new();
        collect_metric_filter_attribute_keys_recursive(
            &json!({
                "filterData": { "attributes": { "service.name": "api", "__proto__": "x", "": "y" } },
                "nested": [{ "attributeFilters": { "env": "prod" } }]
            }),
            &mut attr_keys,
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
