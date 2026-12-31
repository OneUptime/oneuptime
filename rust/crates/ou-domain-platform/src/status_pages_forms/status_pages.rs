use super::*;
use crate::file_response::{
    attachment_response, cached_image_response, compute_etag, is_etag_matched,
    DEFAULT_STATUS_GREEN_FAVICON_PNG,
};
use crate::pg_store::id_of;
use crate::state::{
    AttachmentHolder, AttachmentOwner, ImageOwner, PlatformDomainState, StatusPageRecord,
    StoredFile,
};
use crate::status_page_content;
use crate::{ip_allowlist_allows, PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use ou_base_api::{extract_cookie_value, MASTER_API_KEY_AUDIT_NAME};
use ou_config::escape::escape_xml;
use ou_crypto::{timing_safe_equal, verify_hs256_jwt};
use ou_db_pg::{find_table, operational_wildcard_for, DatabaseRequestType, RbacEngine, UserType};
use ou_wire::HEADER_API_KEY;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// StatusPage Handlers
// ============================================================================

/// Node's answer for a status page that is not there or archived
/// (`STATUS_PAGE_NOT_FOUND_MESSAGE`).
pub(super) const STATUS_PAGE_NOT_FOUND: &str = "Status Page not found";

/// Node's answer for a form that is not there, is off, or is not on the
/// status page named (`FORM_NOT_AVAILABLE_MESSAGE`).
pub(super) const FORM_NOT_AVAILABLE: &str =
    "This form is not available. It may have been turned off, or the link may be out of date.";

pub(super) async fn resolve_status_page(
    state: &PlatformDomainState,
    id_or_domain: &str,
) -> Result<StatusPageRecord, PlatformError> {
    let page = state
        .store
        .find_status_page(id_or_domain)
        .await?
        .ok_or_else(|| PlatformError::NotFound(STATUS_PAGE_NOT_FOUND.to_string()))?;
    if page.is_archived || page.is_project_blocked {
        return Err(PlatformError::NotFound(STATUS_PAGE_NOT_FOUND.to_string()));
    }
    Ok(page)
}

/// `STATUS_PAGE_SIGN_IN_TO_VIEW_MESSAGE`: a private page asked for by
/// somebody who is not signed in to it.
pub(super) const SIGN_IN_TO_VIEW: &str =
    "You do not have access to this status page. Please sign in to view it.";
/// `MASTER_PASSWORD_REQUIRED_MESSAGE`.
pub(super) const MASTER_PASSWORD_REQUIRED: &str = "Master password required";
/// `MASTER_PASSWORD_INVALID_MESSAGE`.
pub(super) const MASTER_PASSWORD_INVALID: &str = "Invalid master password. Please try again.";
/// `MASTER_PASSWORD_COOKIE_IDENTIFIER`: the type its token carries, and the
/// start of its cookie's name (`CookieName.StatusPageMasterPassword`).
pub(super) const MASTER_PASSWORD_COOKIE: &str = "status-page-master-password";
/// `MASTER_PASSWORD_COOKIE_MAX_AGE_IN_DAYS` (7), in seconds.
pub(super) const MASTER_PASSWORD_COOKIE_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;

/// What the master password's cookie holds (`setStatusPageMasterPasswordCookie`).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MasterPasswordClaims {
    pub(super) status_page_id: String,
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) exp: i64,
    /// Keyed version tag bound to the status page's stored master password hash so rotating or
    /// clearing the master password immediately revokes previously issued cookies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pwv: Option<String>,
}

/// The cookie a status page's master password is remembered in (`getStatusPageMasterPasswordKey`).
pub(super) fn master_password_cookie_name(status_page_id: &str) -> String {
    format!("{MASTER_PASSWORD_COOKIE}-{status_page_id}")
}

/// `hasValidMasterPasswordCookie`: the request carries this page's master
/// password token, signed by this installation, bound to the current master password hash, and
/// not expired.
pub(super) fn has_valid_master_password_cookie(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    status_page_id: &str,
    stored_password_hash: &str,
) -> bool {
    let expected_pwv = ou_crypto::credential_version_tag(
        &state.config.token_signing_key,
        "status-page-master-password-v1",
        status_page_id,
        stored_password_hash,
    );
    extract_cookie_value(headers, &master_password_cookie_name(status_page_id))
        .and_then(|token| {
            verify_hs256_jwt::<MasterPasswordClaims>(&token, &state.config.token_signing_key).ok()
        })
        .is_some_and(|claims| {
            claims.status_page_id == status_page_id
                && claims.kind == MASTER_PASSWORD_COOKIE
                && claims.exp > state.config.now().timestamp()
                && claims
                    .pwv
                    .as_deref()
                    .is_some_and(|pwv| ou_crypto::timing_safe_equal(pwv, &expected_pwv))
        })
}

/// Extracts a string or `{"_type": "ObjectID", "value": "..."}` claim from a verified JWT.
pub(super) fn status_page_jwt_id_claim(claims: &Map<String, Value>, key: &str) -> Option<String> {
    match claims.get(key)? {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        _ => None,
    }
}

/// The address of the private user signed in to this status page on this request
/// (`StatusPageService.getSignedInPrivateUserEmail`), `None` when no one is: the page's own
/// sign-in cookie (`user-token-{statusPageId}`), signed by `ou-auth` or Node, and the session
/// behind it read live from the store. The address is the private user's own, never the
/// token's.
pub(crate) async fn signed_in_status_page_reader(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    status_page_id: &str,
) -> Result<Option<String>, PlatformError> {
    let cookie_name = format!("user-token-{status_page_id}");
    let Some(token) = extract_cookie_value(headers, &cookie_name) else {
        return Ok(None);
    };
    let Ok(claims) =
        verify_hs256_jwt::<Map<String, Value>>(&token, &state.config.token_signing_key)
    else {
        return Ok(None);
    };
    let is_live = claims
        .get("exp")
        .and_then(Value::as_i64)
        .is_some_and(|exp| exp > state.config.now().timestamp());
    let is_for_this_page = status_page_jwt_id_claim(&claims, "statusPageId")
        .is_some_and(|page| page.eq_ignore_ascii_case(status_page_id));
    let is_a_session = match claims.get("purpose") {
        None => true,
        Some(purpose) => purpose.as_str() == Some("status-page-session"),
    };
    if !is_live || !is_for_this_page || !is_a_session {
        return Ok(None);
    }
    let (Some(session_id), Some(user_id)) = (
        status_page_jwt_id_claim(&claims, "sessionId"),
        status_page_jwt_id_claim(&claims, "userId"),
    ) else {
        return Ok(None);
    };
    state
        .store
        .signed_in_status_page_reader(status_page_id, &session_id, &user_id)
        .await
}

/// Message returned when an API key belongs to the status page's project but is
/// prevented from reading this specific status page by label-scoped allow or block rules.
const STATUS_PAGE_READ_DENIED: &str = "You do not have permissions to read this Status Page.";

/// Authorizes a request carrying an `ApiKey` header to read a private status page:
///
/// - Validates the key via the request's verified `AuthResolver` props (enforcing key
///   validity, expiry, enabled state, blocked project, and plan cutoffs).
/// - Master API keys are allowed.
/// - Project API keys must belong to the status page's project (a key for another project
///   receives `404 Status Page not found` to prevent cross-project enumeration).
/// - Project API keys must hold `StatusPage` read permission under the standard RBAC rules,
///   including operational wildcard (`ReadAllOperationalResources`), table-wide block rules,
///   label-scoped grants, and label-scoped block rules (`422` when denied).
fn authorize_status_page_api_key(
    headers: &RequestHeaders,
    page: &StatusPageRecord,
) -> Result<(), PlatformError> {
    let props = headers.props()?;
    if props.is_master_admin && props.api_key_name.as_deref() == Some(MASTER_API_KEY_AUDIT_NAME) {
        return Ok(());
    }
    if props.user_type != UserType::Api {
        return Err(PlatformError::BadData("Invalid API Key".to_string()));
    }
    let caller_project = props
        .tenant_id
        .as_deref()
        .ok_or_else(|| PlatformError::NotFound(STATUS_PAGE_NOT_FOUND.to_string()))?;
    if !caller_project.eq_ignore_ascii_case(&page.project_id) {
        return Err(PlatformError::NotFound(STATUS_PAGE_NOT_FOUND.to_string()));
    }
    let Some(table) = find_table("StatusPage") else {
        return Err(PlatformError::Internal(
            "StatusPage table metadata is missing.".to_string(),
        ));
    };
    let held = RbacEngine::held_permissions_for(props, Some(&page.project_id));
    RbacEngine::new()
        .check_table_permission(table, props, DatabaseRequestType::Read, &held)
        .map_err(|err| PlatformError::NotAuthorized(err.to_string()))?;

    let accepted = RbacEngine::table_permissions(table, DatabaseRequestType::Read);
    let wildcard = operational_wildcard_for(table, DatabaseRequestType::Read);
    let page_label_uuids: Vec<Uuid> = page
        .label_ids
        .iter()
        .filter_map(|label_id| Uuid::parse_str(label_id.trim()).ok())
        .collect();

    // Labelled block permissions always override grants on status pages carrying a blocked label.
    let blocked_labels = held.matching_labelled_block_ids(accepted, wildcard);
    if page_label_uuids
        .iter()
        .any(|label_id| blocked_labels.contains(label_id))
    {
        return Err(PlatformError::NotAuthorized(
            STATUS_PAGE_READ_DENIED.to_string(),
        ));
    }

    // A project-wide grant covers every status page in the project; otherwise the status page
    // must carry at least one label covered by a matching allow permission.
    let matching_rows = held.matching_allow_rows(accepted, wildcard);
    let has_project_wide = matching_rows.iter().any(|row| row.is_project_wide());
    if !has_project_wide {
        let granted_labels: HashSet<Uuid> = matching_rows
            .iter()
            .filter(|row| row.is_limited_to_labels())
            .flat_map(|row| &row.label_ids)
            .filter_map(|label_id| Uuid::parse_str(label_id.trim()).ok())
            .collect();
        if !page_label_uuids
            .iter()
            .any(|label_id| granted_labels.contains(label_id))
        {
            return Err(PlatformError::NotAuthorized(
                STATUS_PAGE_READ_DENIED.to_string(),
            ));
        }
    }

    Ok(())
}

async fn resolve_status_page_with_access(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    id_or_domain: &str,
    allow_api_key: bool,
) -> Result<StatusPageRecord, PlatformError> {
    let page = resolve_status_page(state, id_or_domain).await?;
    if !ip_allowlist_allows(&page.ip_allowlist, headers.client_ip()) {
        return Err(PlatformError::Forbidden(match headers.client_ip() {
            Some(ip) => {
                format!("Your IP address {ip} is blocked from accessing this status page.")
            }
            None => "Unable to verify IP address for status page access.".to_string(),
        }));
    }
    if page.is_public {
        return Ok(page);
    }
    if allow_api_key && headers.contains_key(HEADER_API_KEY) {
        authorize_status_page_api_key(headers, &page)?;
        return Ok(page);
    }
    if signed_in_status_page_reader(state, headers, &page.id)
        .await?
        .is_some()
    {
        return Ok(page);
    }
    if let Some(stored) = page.master_password.as_ref() {
        if has_valid_master_password_cookie(state, headers, &page.id, &stored.hash) {
            return Ok(page);
        }
        return Err(PlatformError::NotAuthenticated(
            MASTER_PASSWORD_REQUIRED.to_string(),
        ));
    }
    Err(PlatformError::NotAuthenticated(SIGN_IN_TO_VIEW.to_string()))
}

/// A status page its caller may read on read-only Status Page API endpoints
/// (`StatusPageService.hasReadAccess`): one that is there, not archived and of no blocked
/// project. An IP allow list is asked first, of a public page too; then the page is public, or
/// private with an authorized project/master `ApiKey` header, a live private user session
/// (`user-token-{id}`), or its master password's cookie (`status-page-master-password-{id}`).
pub(crate) async fn resolve_readable_status_page(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    id_or_domain: &str,
) -> Result<StatusPageRecord, PlatformError> {
    resolve_status_page_with_access(state, headers, id_or_domain, true).await
}

/// A status page a visitor may interact with on visitor-only routes (subscribing, managing
/// subscriptions, and embedded forms): identical to [`resolve_readable_status_page`] except
/// project `ApiKey` headers are not accepted so read-only API keys cannot perform visitor
/// mutations or open embedded forms.
pub(crate) async fn resolve_visitor_readable_status_page(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    id_or_domain: &str,
) -> Result<StatusPageRecord, PlatformError> {
    resolve_status_page_with_access(state, headers, id_or_domain, false).await
}

/// Public status page image cache lifetime (`STATUS_PAGE_IMAGE_MAX_AGE_SECONDS = 300`).
pub(super) const PUBLIC_STATUS_PAGE_IMAGE_CACHE_CONTROL: &str = "public, max-age=300";
/// Private status page image cache policy.
pub(super) const PRIVATE_STATUS_PAGE_IMAGE_CACHE_CONTROL: &str = "private, max-age=300";
/// Public status page badge cache policy (`PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL`).
pub(super) const PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL: &str =
    "public, max-age=30, stale-while-revalidate=60";

pub(super) fn status_page_public_title(page: &StatusPageRecord) -> &str {
    page.page_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let trimmed = page.name.trim();
            if trimmed.is_empty() {
                "Status Page"
            } else {
                trimmed
            }
        })
}

pub(crate) fn is_status_page_record_open_to_everyone(page: &StatusPageRecord) -> bool {
    !page.is_archived
        && !page.is_project_blocked
        && page.is_public
        && page.ip_allowlist.is_empty()
        && !page.require_sso_for_login
        && page.master_password.is_none()
}

pub(super) async fn status_page_seo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    let page = resolve_status_page(&state, &id_or_domain).await?;
    // A4-T3-07 (`SearchEngineIndexing.ts:34-35`, `StatusPageAPI.ts:9575-9586`):
    // emit `enableSearchEngineIndexing` and only public `pageDescription` (never fall back to
    // internal team `description`).
    let payload = json!({
        "_id": page.id,
        "id": page.id,
        "title": status_page_public_title(&page),
        "description": page.page_description,
        "defaultLanguage": page.default_language,
        "isPublic": page.is_public,
        "enableSearchEngineIndexing": page.is_search_engine_indexing_enabled,
        "theme": page.theme.as_deref().unwrap_or("Light"),
        "visualTheme": page.visual_theme.as_deref().unwrap_or("Modern"),
    });
    Ok(status_page_content::status_page_json(
        &Method::GET,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &payload,
    ))
}

pub(super) async fn status_page_asset_inner(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    id_or_domain: &str,
    asset_key: &str,
    default_content_type: &'static str,
    not_found_message: &'static str,
    default_fallback: Option<(&'static [u8], &'static str)>,
) -> Result<Response, PlatformError> {
    let page = resolve_status_page(state, id_or_domain).await?;
    let cache_control = if is_status_page_record_open_to_everyone(&page) {
        PUBLIC_STATUS_PAGE_IMAGE_CACHE_CONTROL
    } else {
        PRIVATE_STATUS_PAGE_IMAGE_CACHE_CONTROL
    };
    let image = state
        .store
        .image_of(ImageOwner::StatusPage, &page.id, asset_key)
        .await?;
    if let Some(image) = image {
        return Ok(cached_image_response(
            image.bytes,
            Some(&image.file_type),
            default_content_type,
            cache_control,
            headers,
        ));
    }
    if let Some((fallback_bytes, fallback_ct)) = default_fallback {
        return Ok(cached_image_response(
            fallback_bytes.to_vec(),
            Some(fallback_ct),
            fallback_ct,
            cache_control,
            headers,
        ));
    }
    Err(PlatformError::NotFound(not_found_message.to_string()))
}

pub(super) async fn status_page_favicon(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "favicon",
        "image/x-icon",
        "Status Page not found",
        Some((DEFAULT_STATUS_GREEN_FAVICON_PNG, "image/png")),
    )
    .await
}

pub(super) async fn status_page_logo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "logo",
        "image/png",
        "Status Page logo not found",
        None,
    )
    .await
}

pub(super) async fn status_page_dark_logo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "dark-theme-logo",
        "image/png",
        "Status Page dark theme logo not found",
        None,
    )
    .await
}

pub(super) async fn status_page_cover_image(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    status_page_asset_inner(
        &state,
        &headers,
        &id_or_domain,
        "cover-image",
        "image/png",
        "Status Page cover image not found",
        None,
    )
    .await
}

/// What the badge route's `?token=` holds, as Express's query parser reads it.
pub(super) enum BadgeTokenParam {
    /// No token, or an empty one.
    Missing,
    /// More than one, or `token[...]`: an array or an object, which the
    /// route's hashing refuses.
    Unreadable,
    /// The one token given.
    Given(String),
}

pub(super) fn badge_token_param(query: Option<&str>) -> BadgeTokenParam {
    let mut tokens = Vec::new();
    let mut structured = false;
    for (key, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if key == "token" {
            tokens.push(value.into_owned());
        } else if key.starts_with("token[") {
            structured = true;
        }
    }
    match tokens.as_slice() {
        _ if structured || tokens.len() > 1 => BadgeTokenParam::Unreadable,
        [token] if !token.is_empty() => BadgeTokenParam::Given(token.clone()),
        _ => BadgeTokenParam::Missing,
    }
}

/// A text answer of the badge route (`res.status(code).send(text)`).
pub(super) fn badge_text(status: StatusCode, text: &'static str) -> Response {
    (
        status,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        text,
    )
        .into_response()
}

/// `GET /status-page/badge/{statusPageId}?token=`: the page's overall status as
/// an SVG badge, for a page that shows one, to a link carrying its token
/// (`StatusPageService.findOneByPresentedKey` on `embeddedOverallStatusToken`,
/// compared in constant time). Every failure is Node's catch-all 500.
pub(super) async fn status_page_badge(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let token = match badge_token_param(query.as_deref()) {
        BadgeTokenParam::Missing => {
            return badge_text(StatusCode::BAD_REQUEST, "Token is required");
        }
        BadgeTokenParam::Unreadable => {
            return badge_text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
        BadgeTokenParam::Given(token) => token,
    };
    // An id that is no id is refused before the database is asked, as a
    // BadDataException the route answers as any other error.
    if !is_uuid(&status_page_id) {
        return badge_text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
    }
    let badge = match state.store.find_status_page_badge(&status_page_id).await {
        Ok(badge) => badge,
        Err(_) => {
            return badge_text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };
    // PresentedKey.matches: compared whatever the inputs, then refused when
    // either side is empty.
    let stored = badge
        .as_ref()
        .and_then(|badge| badge.token.clone())
        .unwrap_or_default();
    let is_equal = timing_safe_equal(&token, &stored);
    if badge.is_none() || stored.is_empty() || !is_equal {
        return badge_text(StatusCode::NOT_FOUND, "Status badge not found or disabled");
    }
    let project_id = badge.map(|badge| badge.project_id).unwrap_or_default();
    match render_badge(&state, &headers, &status_page_id, &project_id).await {
        Ok(response) => response,
        Err(_) => badge_text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
    }
}

/// Renders Node's exact 150x20 colored status SVG badge (`StatusPageAPI.ts:1473-1491`).
pub fn render_status_badge_svg(status_name: &str, status_color: &str) -> String {
    let name = escape_xml(status_name);
    let color = escape_xml(status_color);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"150\" height=\"20\">\n\
  <linearGradient id=\"b\" x2=\"0\" y2=\"100%\">\n\
    <stop offset=\"0\" stop-color=\"#bbb\" stop-opacity=\".1\"/>\n\
    <stop offset=\"1\" stop-opacity=\".1\"/>\n\
  </linearGradient>\n\
  <mask id=\"a\">\n\
    <rect width=\"150\" height=\"20\" rx=\"3\" fill=\"#fff\"/>\n\
  </mask>\n\
  <g mask=\"url(#a)\">\n\
    <path fill=\"#555\" d=\"M0 0h50v20H0z\"/>\n\
    <path fill=\"{color}\" d=\"M50 0h100v20H50z\"/>\n\
    <path fill=\"url(#b)\" d=\"M0 0h150v20H0z\"/>\n\
  </g>\n\
  <g fill=\"#fff\" text-anchor=\"middle\" font-family=\"DejaVu Sans,Verdana,Geneva,sans-serif\" font-size=\"11\">\n\
    <text x=\"25\" y=\"15\" fill=\"#010101\" fill-opacity=\".3\">status</text>\n\
    <text x=\"25\" y=\"14\">status</text>\n\
    <text x=\"100\" y=\"15\" fill=\"#010101\" fill-opacity=\".3\">{name}</text>\n\
    <text x=\"100\" y=\"14\">{name}</text>\n\
  </g>\n\
</svg>"
    )
}

pub(super) fn default_color_for_status_name(name: &str) -> &'static str {
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("operational") || lower == "up" {
        "#2ab57d"
    } else if lower.contains("degraded") || lower.contains("partial") || lower.contains("warning") {
        "#f59e0b"
    } else if lower.contains("offline") || lower.contains("outage") || lower.contains("down") {
        "#ef4444"
    } else if lower.contains("not monitored") {
        "#6b7280"
    } else {
        "#808080"
    }
}

pub(super) async fn render_badge(
    state: &Arc<PlatformDomainState>,
    request_headers: &HeaderMap,
    status_page_id: &str,
    project_id: &str,
) -> Result<Response, PlatformError> {
    let (status_name, status_color) =
        if state.store.pg_pool().is_some() && id_of(status_page_id).is_some() {
            let page_uuid = id_of(status_page_id)
                .ok_or_else(|| PlatformError::BadData("Invalid status page ID.".to_string()))?;
            status_page_content::badge_status(state, page_uuid, project_id).await?
        } else {
            let page = resolve_status_page(state, status_page_id).await?;
            let content = state.store.status_page_content(&page.id).await?;
            let name = if content.overall_status.trim().is_empty() {
                "Unknown".to_string()
            } else {
                content.overall_status
            };
            let color = default_color_for_status_name(&name).to_string();
            (name, color)
        };

    let svg = render_status_badge_svg(&status_name, &status_color);
    let etag = compute_etag(svg.as_bytes());
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(PUBLIC_STATUS_PAGE_BADGE_CACHE_CONTROL),
    );
    if let Ok(etag_val) = HeaderValue::from_str(&etag) {
        headers.insert(header::ETAG, etag_val);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; script-src 'none'; object-src 'none'"),
    );

    if is_etag_matched(request_headers, &etag) {
        return Ok((StatusCode::NOT_MODIFIED, headers, Vec::new()).into_response());
    }

    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("image/svg+xml; charset=utf-8"),
    );
    Ok((StatusCode::OK, headers, svg).into_response())
}

/// A file of `holder`, uploaded in `project_id` (`FileOwnership.findProjectAttachment`):
/// one of its files, of the project it belongs to. Ids are compared in lower case.
pub(super) async fn project_attachment(
    state: &PlatformDomainState,
    holder: &AttachmentHolder,
    file_id: &str,
    project_id: &str,
) -> Result<Option<StoredFile>, PlatformError> {
    let file_id = file_id.to_lowercase();
    if !holder
        .file_ids
        .iter()
        .any(|attached| attached.to_lowercase() == file_id)
    {
        return Ok(None);
    }
    Ok(state.store.get_file(&file_id).await?.filter(|file| {
        file.project_id
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case(project_id))
    }))
}

pub(crate) fn attachment_not_found() -> PlatformError {
    PlatformError::NotFound(ATTACHMENT_NOT_FOUND.to_string())
}

/// `GET /status-page/status-page-announcement/attachment/{statusPageId}/{announcementId}/{fileId}`:
/// a file of an announcement the page shows, to anyone who may read the page.
pub(super) async fn status_page_announcement_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, announcement_id, file_id)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &announcement_id, &file_id]
        .iter()
        .all(|id| is_uuid(id))
    {
        return Err(attachment_not_found());
    }
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if !page.show_announcements {
        return Err(attachment_not_found());
    }
    // Only an announcement the page shows already (`shownAnnouncements`).
    let now = state.config.now();
    let holder = state
        .store
        .find_attachment_holder(AttachmentOwner::StatusPageAnnouncement, &announcement_id)
        .await?
        .filter(|holder| {
            holder.project_id.eq_ignore_ascii_case(&page.project_id)
                && holder
                    .status_page_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&page.id))
                && holder.show_at.is_some_and(|show_at| show_at <= now)
        })
        .ok_or_else(attachment_not_found)?;
    let file = project_attachment(&state, &holder, &file_id, &page.project_id)
        .await?
        .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

/// `GET /status-page/scheduled-maintenance-public-note/attachment/{statusPageId}/{scheduledMaintenanceId}/{noteId}/{fileId}`:
/// a file of a published note of an event the page shows.
pub(super) async fn status_page_maintenance_note_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((status_page_id, maintenance_id, note_id, file_id)): Path<(
        String,
        String,
        String,
        String,
    )>,
) -> Result<Response, PlatformError> {
    if ![&status_page_id, &maintenance_id, &note_id, &file_id]
        .iter()
        .all(|id| is_uuid(id))
    {
        return Err(attachment_not_found());
    }
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    if !page.show_scheduled_maintenance_events {
        return Err(attachment_not_found());
    }
    // Only an event the page shows (`shownScheduledMaintenance`).
    let now = state.config.now();
    state
        .store
        .get_scheduled_maintenance(&page.project_id, &maintenance_id)
        .await?
        .filter(|event| {
            event.is_visible_on_status_page
                && event.publish_on_status_page_at.is_none_or(|at| at <= now)
                && event
                    .status_page_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&page.id))
        })
        .ok_or_else(attachment_not_found)?;
    // Published notes only: one waiting for approval is shown nowhere.
    let holder = state
        .store
        .find_attachment_holder(AttachmentOwner::ScheduledMaintenancePublicNote, &note_id)
        .await?
        .filter(|note| {
            note.is_published
                && note.project_id.eq_ignore_ascii_case(&page.project_id)
                && note
                    .scheduled_maintenance_id
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&maintenance_id))
        })
        .ok_or_else(attachment_not_found)?;
    let file = project_attachment(&state, &holder, &file_id, &page.project_id)
        .await?
        .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, &headers))
}

pub(super) async fn status_page_overview(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
    Query(query): Query<status_page_content::OverviewQuery>,
    body: Bytes,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::overview(
            &state,
            &method,
            &headers,
            &id_or_domain,
            &query,
            &body,
        )
        .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let payload = json!({
        "statusPage": {
            "id": page.id,
            "name": page.name,
            "description": page.description,
            "isPublic": page.is_public,
            "overallStatus": content.overall_status,
            "uptimePercentage": content.uptime_percentage,
        },
        "resources": content.resources,
        "incidents": content.incidents,
        "episodes": content.episodes,
        "scheduledMaintenanceEvents": content.scheduled_maintenances,
        "announcements": content.announcements,
    });
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &payload,
    ))
}

pub(super) async fn status_page_summary(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::summary(&state, &method, &headers, &id_or_domain).await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let overall_status = if content.overall_status.trim().is_empty() {
        Value::Null
    } else {
        let color = default_color_for_status_name(&content.overall_status);
        let is_op = content
            .overall_status
            .trim()
            .eq_ignore_ascii_case("Operational");
        json!({
            "name": content.overall_status,
            "color": color,
            "isOperational": is_op,
        })
    };
    let resources: Vec<Value> = content
        .resources
        .iter()
        .filter_map(|r| {
            let id = r
                .get("id")
                .or_else(|| r.get("_id"))
                .and_then(Value::as_str)?
                .to_string();
            let name = r
                .get("displayName")
                .or_else(|| r.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let status_name = r
                .get("currentStatus")
                .and_then(|s| s.get("name").and_then(Value::as_str))
                .or_else(|| r.get("status").and_then(Value::as_str))
                .unwrap_or("Operational");
            let is_monitored = r
                .get("isMonitored")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let current_status = if is_monitored {
                json!({
                    "name": status_name,
                    "color": default_color_for_status_name(status_name),
                    "isOperational": status_name.eq_ignore_ascii_case("Operational"),
                })
            } else {
                Value::Null
            };
            Some(json!({
                "id": id,
                "name": name,
                "groupName": r.get("groupName").cloned().unwrap_or(Value::Null),
                "currentStatus": current_status,
                "isMonitored": is_monitored,
                "isUnderMaintenance": r.get("isUnderMaintenance").and_then(Value::as_bool).unwrap_or(false),
            }))
        })
        .collect();
    let active_incidents: Vec<Value> = content
        .incidents
        .iter()
        .filter(|inc| {
            inc.get("isResolved").and_then(Value::as_bool) != Some(true)
                && inc.get("isResolvedState").and_then(Value::as_bool) != Some(true)
                && inc
                    .get("currentIncidentState")
                    .and_then(|s| s.get("isResolvedState").and_then(Value::as_bool))
                    != Some(true)
        })
        .filter_map(|inc| {
            let id = inc
                .get("id")
                .or_else(|| inc.get("_id"))
                .and_then(Value::as_str)?;
            Some(json!({
                "id": id,
                "title": inc.get("title").and_then(Value::as_str).unwrap_or(""),
                "declaredAt": inc.get("declaredAt").cloned().unwrap_or(Value::Null),
                "state": inc.get("state").cloned().unwrap_or(Value::Null),
                "severity": inc.get("severity").cloned().unwrap_or(Value::Null),
                "affectedResourceIds": inc.get("affectedResourceIds").cloned().unwrap_or_else(|| json!([])),
            }))
        })
        .collect();
    let mut ongoing = Vec::new();
    let mut upcoming = Vec::new();
    for ev in &content.scheduled_maintenances {
        let Some(id) = ev
            .get("id")
            .or_else(|| ev.get("_id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let state_str = ev.get("state").and_then(Value::as_str).unwrap_or("");
        if state_str.eq_ignore_ascii_case("Ended") || state_str.eq_ignore_ascii_case("Completed") {
            continue;
        }
        let item = json!({
            "id": id,
            "title": ev.get("title").and_then(Value::as_str).unwrap_or(""),
            "startsAt": ev.get("startsAt").cloned().unwrap_or(Value::Null),
            "endsAt": ev.get("endsAt").cloned().unwrap_or(Value::Null),
            "state": if state_str.is_empty() { Value::Null } else { json!(state_str) },
            "affectedResourceIds": ev.get("affectedResourceIds").cloned().unwrap_or_else(|| json!([])),
        });
        if state_str.eq_ignore_ascii_case("Ongoing") {
            ongoing.push(item);
        } else {
            upcoming.push(item);
        }
    }
    let payload = json!({
        "overallStatus": overall_status,
        "resources": resources,
        "activeIncidents": active_incidents,
        "ongoingScheduledMaintenance": ongoing,
        "upcomingScheduledMaintenance": upcoming,
    });
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &payload,
    ))
}

pub(super) async fn status_page_incidents(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::incidents(&state, &method, &headers, &id_or_domain, None)
            .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "incidents": content.incidents }),
    ))
}

pub(super) async fn status_page_incident_item(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path((id_or_domain, incident_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::incidents(
            &state,
            &method,
            &headers,
            &id_or_domain,
            Some(&incident_id),
        )
        .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let item = content
        .incidents
        .iter()
        .find(|i| i.get("id").and_then(Value::as_str) == Some(incident_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Incident not found.".to_string()))?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "incident": item }),
    ))
}

pub(super) async fn status_page_episodes(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::episodes(&state, &method, &headers, &id_or_domain, None).await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "episodes": content.episodes }),
    ))
}

pub(super) async fn status_page_episode_item(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path((id_or_domain, episode_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::episodes(
            &state,
            &method,
            &headers,
            &id_or_domain,
            Some(&episode_id),
        )
        .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let item = content
        .episodes
        .iter()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(episode_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Episode not found.".to_string()))?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "episode": item }),
    ))
}

pub(super) async fn status_page_maintenances(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::maintenances(&state, &method, &headers, &id_or_domain, None)
            .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "scheduledMaintenanceEvents": content.scheduled_maintenances }),
    ))
}
