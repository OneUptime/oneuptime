use super::*;
use crate::file_response::{
    attachment_response, cached_image_response, compute_etag, is_etag_matched,
    DEFAULT_STATUS_GREEN_FAVICON_PNG,
};
use crate::pg_store::id_of;
use crate::state::{
    AttachmentHolder, AttachmentOwner, PlatformDomainState, StatusPageRecord, StoredFile,
};
use crate::status_page_content;
use crate::{ip_allowlist_allows, PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use ou_base_api::extract_cookie_value;
use ou_crypto::{timing_safe_equal, verify_hs256_jwt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::Arc;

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
}

/// The cookie a status page's master password is remembered in (`getStatusPageMasterPasswordKey`).
pub(super) fn master_password_cookie_name(status_page_id: &str) -> String {
    format!("{MASTER_PASSWORD_COOKIE}-{status_page_id}")
}

/// `hasValidMasterPasswordCookie`: the request carries this page's master
/// password token, signed by this installation and not expired.
pub(super) fn has_valid_master_password_cookie(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    status_page_id: &str,
) -> bool {
    extract_cookie_value(headers, &master_password_cookie_name(status_page_id))
        .and_then(|token| {
            verify_hs256_jwt::<MasterPasswordClaims>(&token, &state.config.token_signing_key).ok()
        })
        .is_some_and(|claims| {
            claims.status_page_id == status_page_id
                && claims.kind == MASTER_PASSWORD_COOKIE
                && claims.exp > state.config.now().timestamp()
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

/// A status page its caller may read (`StatusPageService.hasReadAccess`): one that is there,
/// not archived and of no blocked project. An IP allow list is asked first, of a public page
/// too; then the page is public, or private with a live private user session
/// (`user-token-{id}`) or its master password's cookie (`status-page-master-password-{id}`).
pub(crate) async fn resolve_readable_status_page(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    id_or_domain: &str,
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
    if signed_in_status_page_reader(state, headers, &page.id)
        .await?
        .is_some()
    {
        return Ok(page);
    }
    if page.master_password.is_some() {
        if has_valid_master_password_cookie(state, headers, &page.id) {
            return Ok(page);
        }
        return Err(PlatformError::NotAuthenticated(
            MASTER_PASSWORD_REQUIRED.to_string(),
        ));
    }
    Err(PlatformError::NotAuthenticated(SIGN_IN_TO_VIEW.to_string()))
}

pub(super) fn public_page_not_found_response() -> Response {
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

/// The public page a feed is asked for, when whoever asks may read it.
pub(super) async fn public_feed_page(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    id_or_domain: &str,
) -> Result<Option<StatusPageRecord>, PlatformError> {
    match resolve_readable_status_page(state, headers, id_or_domain).await {
        Ok(page) => Ok(Some(page).filter(|page| page.is_public)),
        Err(
            PlatformError::NotFound(_)
            | PlatformError::Forbidden(_)
            | PlatformError::NotAuthenticated(_),
        ) => Ok(None),
        Err(failed) => Err(failed),
    }
}

pub(super) async fn status_page_rss_by_host(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Response, PlatformError> {
    let host = extract_host_without_port(&headers);
    Ok(match public_feed_page(&state, &headers, &host).await? {
        Some(page) => rss_response(&state, &page).await?,
        None => public_page_not_found_response(),
    })
}

pub(super) async fn status_page_rss_by_id(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Response, PlatformError> {
    Ok(
        match public_feed_page(&state, &headers, &status_page_id).await? {
            Some(page) => rss_response(&state, &page).await?,
            None => public_page_not_found_response(),
        },
    )
}

pub(super) async fn rss_response(
    state: &PlatformDomainState,
    page: &StatusPageRecord,
) -> Result<Response, PlatformError> {
    let content = state.store.status_page_content(&page.id).await?;
    let link = status_page_url(&state.config, &page.id, &page.domains);
    let body = render_status_page_rss(page, &content, &link);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/rss+xml; charset=utf-8"),
    );
    if !page.is_search_engine_indexing_enabled {
        headers.insert(
            header::HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex"),
        );
    }
    Ok((StatusCode::OK, headers, body).into_response())
}

pub(super) async fn status_page_llms_by_id(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Response, PlatformError> {
    Ok(match state.store.find_status_page(&status_page_id).await? {
        Some(page) if is_status_page_llms_txt_served(&page) => {
            status_page_llms_txt_response(&page, &headers, true)
        }
        _ => status_page_llms_not_found_response(),
    })
}

/// Whether a status page's `llms.txt` is served: for a public page that is there - not
/// archived, not of a blocked project, which read as no page at all. It names only the page's
/// title and the addresses of its feed and API (Node's `handleLlmsTxt`), which say nothing the
/// page's own access does not decide.
pub(crate) fn is_status_page_llms_txt_served(page: &StatusPageRecord) -> bool {
    page.is_public && !page.is_archived && !page.is_project_blocked
}

/// Shared response builder for `/llms.txt`.
pub fn llms_txt_ok_response(body: String, allow_indexing: bool) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    // Both LlmsTxt.ts (status page and public dashboard) let it be kept ten minutes.
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=600"),
    );
    if !allow_indexing {
        headers.insert(
            header::HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex"),
        );
    }
    (StatusCode::OK, headers, body).into_response()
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

pub(super) fn status_page_public_description(page: &StatusPageRecord) -> &str {
    page.page_description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(page.description.as_str())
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
    let payload = json!({
        "_id": page.id,
        "id": page.id,
        "title": status_page_public_title(&page),
        "description": status_page_public_description(&page),
        "defaultLanguage": page.default_language,
        "isPublic": page.is_public,
        "isSearchEngineIndexingEnabled": page.is_search_engine_indexing_enabled,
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
    if let Some(bytes) = page.assets.get(asset_key).cloned() {
        return Ok(cached_image_response(
            bytes,
            page.asset_file_types.get(asset_key).map(String::as_str),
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
    match render_badge(&state, &headers, &status_page_id).await {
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
    state: &PlatformDomainState,
    request_headers: &HeaderMap,
    status_page_id: &str,
) -> Result<Response, PlatformError> {
    let (status_name, status_color) =
        if state.store.pg_pool().is_some() && id_of(status_page_id).is_some() {
            let page_uuid = id_of(status_page_id)
                .ok_or_else(|| PlatformError::BadData("Invalid status page ID.".to_string()))?;
            status_page_content::badge_status(state, page_uuid).await?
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

#[derive(Deserialize, Default)]
pub(super) struct IncidentCategoryQuery {
    category: Option<String>,
}

pub(super) async fn status_page_incidents(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(id_or_domain): Path<String>,
    Query(query): Query<IncidentCategoryQuery>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::incidents(
            &state,
            &method,
            &headers,
            &id_or_domain,
            None,
            query.category.as_deref(),
        )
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
            None,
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
