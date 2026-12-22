//! Browser-bound OAuth state token helpers and redirect builders for GitHub App connect.

use super::*;
use crate::state::{CoreDomainState, GitHubConnectStateRecord, GitHubUserInstallation};
use crate::DomainError;
use aws_lc_rs::rand as aws_rand;
use axum::http::header::{COOKIE, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ou_auth::HttpProtocol;
use ou_crypto::timing_safe_equal;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::time::Duration;

/// Generates a 32-byte cryptographically random base64url (43-char) token.
pub fn generate_oauth_token() -> String {
    let mut bytes = [0u8; 32];
    let _ = aws_rand::fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Validates a 43-character base64url token (`^[A-Za-z0-9_-]{43}$`).
pub fn is_well_formed_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// SHA-256 hex digest of a token (state or browser-binding cookie).
pub fn sha256_hex(value: &str) -> String {
    ou_crypto::sha256_hex(value.as_bytes())
}

/// Extracts a named cookie value from request `Cookie` headers.
pub fn get_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    for header_val in headers.get_all(COOKIE) {
        let Ok(raw) = header_val.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// Builds the `Set-Cookie` header value for `oneuptime-workspace-oauth-binding`.
fn build_binding_set_cookie(token: &str, protocol: HttpProtocol) -> String {
    let secure = if protocol == HttpProtocol::Https {
        "; Secure"
    } else {
        ""
    };
    format!(
        "{BROWSER_BINDING_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={WORKSPACE_OAUTH_STATE_TTL_SECS}{secure}"
    )
}

/// RFC 3986 unreserved characters (`-`, `_`, `.`, `~`) remain unescaped, matching JS `encodeURIComponent`
/// for base64url tokens, GitHub app slugs, and repository owner/name path segments.
const URI_COMPONENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

pub(super) fn encode_uri_component(s: &str) -> String {
    utf8_percent_encode(s, URI_COMPONENT_ENCODE_SET).to_string()
}

pub(super) fn base_origin(state: &CoreDomainState) -> String {
    let scheme = match state.config.http_protocol {
        HttpProtocol::Https => "https",
        HttpProtocol::Http => "http",
    };
    let host = state.config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() { "localhost" } else { host };
    format!("{scheme}://{host}")
}

pub(super) fn connect_return_url(state: &CoreDomainState) -> String {
    format!(
        "{}/dashboard/connect-return?provider=github",
        base_origin(state)
    )
}

pub(super) fn project_code_url(state: &CoreDomainState, project_id: &str) -> String {
    format!("{}/dashboard/{project_id}/code", base_origin(state))
}

pub(super) fn redirect_response(location: &str, set_cookie: Option<&str>) -> Response {
    let mut resp = (StatusCode::FOUND, "").into_response();
    if let Ok(val) = HeaderValue::from_str(location) {
        resp.headers_mut().insert(LOCATION, val);
    }
    if let Some(cookie) = set_cookie {
        if let Ok(val) = HeaderValue::from_str(cookie) {
            resp.headers_mut().append(SET_COOKIE, val);
        }
    }
    resp
}

pub(super) fn redirect_error(
    state: &CoreDomainState,
    project_id: Option<&str>,
    code: ConnectCallbackError,
) -> Response {
    let location = match project_id {
        Some(pid) => format!(
            "{}?error={}",
            project_code_url(state, pid),
            encode_uri_component(code.as_str())
        ),
        None => format!(
            "{}&error={}",
            connect_return_url(state),
            encode_uri_component(code.as_str())
        ),
    };
    redirect_response(&location, None)
}

// ============================================================================
// WorkspaceOAuthState Storage (Valkey / CacheBackend)
// ============================================================================

pub(super) async fn create_oauth_state(
    state: &CoreDomainState,
    headers: &HeaderMap,
    flow: WorkspaceOAuthFlow,
    project_id: &str,
    user_id: &str,
    offered_installations: Vec<GitHubUserInstallation>,
) -> Result<(String, String), DomainError> {
    let existing_binding =
        get_cookie(headers, BROWSER_BINDING_COOKIE_NAME).filter(|v| is_well_formed_token(v));
    let browser_binding = existing_binding.unwrap_or_else(generate_oauth_token);
    let set_cookie = build_binding_set_cookie(&browser_binding, state.config.http_protocol);

    let oauth_state = generate_oauth_token();
    let state_hash = sha256_hex(&oauth_state);
    let expires_at_ms = state
        .now_ms()
        .saturating_add(i64::try_from(WORKSPACE_OAUTH_STATE_TTL_SECS).unwrap_or(900) * 1000);

    let record = WorkspaceOAuthStateRecord {
        flow,
        project_id: project_id.to_string(),
        user_id: user_id.to_string(),
        browser_binding_hash: sha256_hex(&browser_binding),
        expires_at_ms,
        offered_installations,
    };

    let serialized = serde_json::to_string(&record)
        .map_err(|err| DomainError::Internal(format!("serializing oauth state: {err}")))?;
    let key = format!("{WORKSPACE_OAUTH_STATE_PREFIX}{state_hash}");
    let ttl = Duration::from_secs(WORKSPACE_OAUTH_STATE_TTL_SECS);

    if let Some(cache) = state.cache.as_ref() {
        cache
            .set(&key, serialized, ttl)
            .await
            .map_err(|err| DomainError::Internal(format!("saving oauth state: {err}")))?;
    } else {
        state
            .store
            .save_github_connect_state(
                &state_hash,
                GitHubConnectStateRecord {
                    project_id: project_id.to_string(),
                    user_id: user_id.to_string(),
                    expires_at_ms,
                },
            )
            .await?;
    }

    Ok((oauth_state, set_cookie))
}

pub(super) async fn consume_oauth_state(
    state: &CoreDomainState,
    headers: &HeaderMap,
    raw_state: Option<&str>,
    allowed_flows: &[WorkspaceOAuthFlow],
) -> Option<WorkspaceOAuthStateRecord> {
    let raw_state = raw_state?;
    if !is_well_formed_token(raw_state) {
        return None;
    }
    let key = format!("{WORKSPACE_OAUTH_STATE_PREFIX}{}", sha256_hex(raw_state));

    let raw_record = if let Some(atomic) = state.atomic_cache.as_ref() {
        atomic.take(&key).await.ok().flatten()
    } else if let Some(cache) = state.cache.as_ref() {
        let val = cache.get(&key).await.ok().flatten();
        if val.is_some() {
            let _ = cache.delete(&key).await;
        }
        val
    } else {
        None
    };

    validate_oauth_state_record(state, headers, raw_record.as_deref(), allowed_flows)
}

pub(super) async fn peek_oauth_state(
    state: &CoreDomainState,
    headers: &HeaderMap,
    raw_state: Option<&str>,
    allowed_flows: &[WorkspaceOAuthFlow],
) -> Option<WorkspaceOAuthStateRecord> {
    let raw_state = raw_state?;
    if !is_well_formed_token(raw_state) {
        return None;
    }
    let key = format!("{WORKSPACE_OAUTH_STATE_PREFIX}{}", sha256_hex(raw_state));
    let raw_record = match state.cache.as_ref() {
        Some(cache) => cache.get(&key).await.ok().flatten(),
        None => None,
    };
    validate_oauth_state_record(state, headers, raw_record.as_deref(), allowed_flows)
}

pub(super) fn validate_oauth_state_record(
    state: &CoreDomainState,
    headers: &HeaderMap,
    raw_record: Option<&str>,
    allowed_flows: &[WorkspaceOAuthFlow],
) -> Option<WorkspaceOAuthStateRecord> {
    let record: WorkspaceOAuthStateRecord = serde_json::from_str(raw_record?).ok()?;
    if !allowed_flows.contains(&record.flow) {
        return None;
    }
    if record.expires_at_ms <= state.now_ms() {
        return None;
    }
    let cookie_val = get_cookie(headers, BROWSER_BINDING_COOKIE_NAME)?;
    if !is_well_formed_token(&cookie_val) {
        return None;
    }
    let cookie_hash = sha256_hex(&cookie_val);
    if !timing_safe_equal(&cookie_hash, &record.browser_binding_hash) {
        return None;
    }
    if record.project_id.trim().is_empty() || record.user_id.trim().is_empty() {
        return None;
    }
    Some(record)
}

// ============================================================================
// HTTP Route Handlers (OAuth Start, Installation Choices, Callback)
// ============================================================================
