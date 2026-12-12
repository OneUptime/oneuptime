//! Phase 5 Wave 5 (`#13743`), Wave 6 (`#13744`), and Phase 5.9 (`#13766`)
//! Platform Domain crate (`ou-domain-platform`).
//!
//! Provides complete, zero-unsafe Rust domain engines and Axum routers for:
//! - SLOs, SLIs, Error Budgets, Burn Rate Rules, Policy Tiers, Deploy Gate,
//!   Release Check (`HTTP 412`), and Monthly Reports (`slo`)
//! - Status Pages, Subscribers (including legacy non-mutating unsubscribe),
//!   RSS & `/llms.txt`, Scheduled Maintenance forward-only stages & batched
//!   monitor pause/release, and Public/Custom-Domain Forms (`status_pages_forms`)
//! - Security Cases, Playbook Runs (two-person rule, target narrowing, CAS, undo),
//!   Watchlists, Attack Campaigns, Firewall Blocklist Feeds (constant fallback,
//!   24h rotation grace), Data Observability, Data Security, and Data Sources (`security_data`)
//! - Dashboards, PublicDashboard (`/llms.txt` + 404/`noindex`), Mattermost,
//!   VideoCall OAuth (Zoom/Google Meet/MS Teams), and Topology (`dashboards_integrations`)
//! - RFC 5545 `.ics` Calendar Feeds, ShortLinks, ToolImport (11 sources, human-only),
//!   and `StatusAPI` / `VersionAPI` (`ical_shortlink_import_ops`).

pub mod dashboards_integrations;
pub mod ical_shortlink_import_ops;
pub mod security_data;
pub mod slo;
pub mod state;
pub mod status_pages_forms;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use serde_json::Value;
use state::{CallerPrincipal, CredentialKind, PlatformDomainState};
use std::collections::HashSet;
use std::sync::Arc;
use thiserror::Error;

/// Unified wire-compliant HTTP error type for `ou-domain-platform`.
#[derive(Debug, Error)]
pub enum PlatformError {
    /// HTTP 400 Bad Data.
    #[error("{0}")]
    BadData(String),
    /// HTTP 401 Not Authenticated.
    #[error("{0}")]
    NotAuthenticated(String),
    /// HTTP 403 Forbidden.
    #[error("{0}")]
    Forbidden(String),
    /// HTTP 404 Not Found.
    #[error("{0}")]
    NotFound(String),
    /// HTTP 405 Method Not Allowed with required `Allow` header.
    #[error("{message}")]
    MethodNotAllowed {
        /// Constant error message.
        message: String,
        /// Allowed HTTP methods header value.
        allow: &'static str,
    },
    /// HTTP 409 Conflict.
    #[error("{0}")]
    Conflict(String),
    /// HTTP 412 Precondition Failed carrying an exact JSON response payload
    /// (used by `release-check` when `failWithStatusCode = true` and `!isSafeToContinue`).
    #[error("Precondition failed")]
    PreconditionFailed(Value),
    /// HTTP 422 Not Authorized (OneUptime `NotAuthorizedException` convention).
    #[error("{0}")]
    NotAuthorized(String),
    /// HTTP 429 Too Many Requests with `Retry-After` seconds.
    #[error("{message}")]
    TooManyRequests {
        /// Human-readable rate-limit refusal.
        message: String,
        /// Whole seconds until retry.
        retry_after_secs: u64,
    },
    /// HTTP 500 Internal Server Error.
    #[error("{0}")]
    Internal(String),
    /// HTTP 503 Service Unavailable with optional `Retry-After` seconds.
    #[error("{message}")]
    ServiceUnavailable {
        /// Human-readable unavailability message.
        message: String,
        /// Optional `Retry-After` seconds.
        retry_after_secs: Option<u64>,
    },
}

impl IntoResponse for PlatformError {
    fn into_response(self) -> Response {
        match self {
            Self::PreconditionFailed(payload) => {
                (StatusCode::PRECONDITION_FAILED, Json(payload)).into_response()
            }
            Self::MethodNotAllowed { message, allow } => {
                let mut headers = HeaderMap::new();
                headers.insert(header::ALLOW, HeaderValue::from_static(allow));
                (
                    StatusCode::METHOD_NOT_ALLOWED,
                    headers,
                    Json(serde_json::json!({ "message": message })),
                )
                    .into_response()
            }
            Self::TooManyRequests {
                message,
                retry_after_secs,
            } => {
                let envelope = build_error_response(
                    ExceptionCode::TooManyRequestsException,
                    &message,
                    ErrorField::Message,
                    None,
                    None,
                    None,
                );
                let mut headers = HeaderMap::new();
                if let Ok(val) = HeaderValue::from_str(&retry_after_secs.max(1).to_string()) {
                    headers.insert(header::RETRY_AFTER, val);
                }
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    headers,
                    Json(Value::Object(envelope.body)),
                )
                    .into_response()
            }
            Self::ServiceUnavailable {
                message,
                retry_after_secs,
            } => {
                let envelope = build_error_response(
                    ExceptionCode::ServiceUnavailableException,
                    &message,
                    ErrorField::Message,
                    None,
                    None,
                    retry_after_secs.map(|s| s as f64),
                );
                let mut headers = HeaderMap::new();
                if let Some(ra) = envelope.retry_after {
                    if let Ok(val) = HeaderValue::from_str(&ra) {
                        headers.insert(header::RETRY_AFTER, val);
                    }
                }
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    headers,
                    Json(Value::Object(envelope.body)),
                )
                    .into_response()
            }
            other => {
                let code = match &other {
                    Self::BadData(_) => ExceptionCode::BadDataException,
                    Self::NotAuthenticated(_) => ExceptionCode::NotAuthenticatedException,
                    Self::Forbidden(_) => ExceptionCode::ForbiddenException,
                    Self::NotFound(_) => ExceptionCode::NotFoundException,
                    Self::Conflict(_) => ExceptionCode::ConflictException,
                    Self::NotAuthorized(_) => ExceptionCode::NotAuthorizedException,
                    Self::Internal(_) => ExceptionCode::ServerException,
                    Self::PreconditionFailed(_)
                    | Self::MethodNotAllowed { .. }
                    | Self::TooManyRequests { .. }
                    | Self::ServiceUnavailable { .. } => ExceptionCode::ServerException,
                };
                let envelope = build_error_response(
                    code,
                    &other.to_string(),
                    ErrorField::Message,
                    None,
                    None,
                    None,
                );
                let status = StatusCode::from_u16(envelope.status)
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                (status, Json(Value::Object(envelope.body))).into_response()
            }
        }
    }
}

// ============================================================================
// Caller Principal Extraction & CommonAPI Guards
// ============================================================================

/// Extracts client IP from forwarded headers (`x-forwarded-for`, `x-real-ip`), defaulting to `"127.0.0.1"`.
pub fn extract_client_ip(headers: &HeaderMap) -> String {
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = xff
            .split(',')
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return first.to_string();
        }
    }
    if let Some(xri) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return xri.to_string();
    }
    "127.0.0.1".to_string()
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Extracts an authenticated `CallerPrincipal` from request headers, or `None` if anonymous.
pub fn extract_principal(headers: &HeaderMap) -> Option<CallerPrincipal> {
    let has_master_key = header_str(headers, "masterapikey").is_some()
        || header_str(headers, "x-master-api-key").is_some();
    let has_api_key = header_str(headers, "apikey").is_some();
    let user_id = header_str(headers, "x-user-id");
    let has_bearer_or_cookie = header_str(headers, "authorization").is_some()
        || header_str(headers, "cookie").is_some_and(|c| c.contains("user-token="));

    let kind = if has_master_key {
        CredentialKind::MasterApiKey
    } else if has_api_key {
        CredentialKind::ApiKey
    } else if user_id.is_some() || has_bearer_or_cookie {
        CredentialKind::HumanSession
    } else {
        return None;
    };

    let project_id = header_str(headers, "tenantid").or_else(|| header_str(headers, "projectid"));
    let user_name = header_str(headers, "x-user-name");

    let permissions: HashSet<String> = header_str(headers, "x-permissions")
        .map(|csv| {
            csv.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let reads_every_record_in_project = header_str(headers, "x-reads-every-record")
        .map(|v| !v.eq_ignore_ascii_case("false"))
        .unwrap_or(true);

    let is_project_member = header_str(headers, "x-project-member")
        .map(|v| !v.eq_ignore_ascii_case("false"))
        .unwrap_or(project_id.is_some());

    let creatable_resource_kinds: HashSet<String> = match header_str(headers, "x-creatable-kinds") {
        Some(raw) if raw.eq_ignore_ascii_case("none") => HashSet::new(),
        Some(csv) => csv
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect(),
        None => [
            "team",
            "onCallPolicy",
            "onCallSchedule",
            "escalationRule",
            "monitor",
            "statusPage",
            "statusPageResource",
            "statusPageSubscriber",
        ]
        .into_iter()
        .map(ToString::to_string)
        .collect(),
    };

    let is_read_only =
        header_str(headers, "x-read-only").is_some_and(|v| v.eq_ignore_ascii_case("true"));

    Some(CallerPrincipal {
        kind,
        user_id: if kind == CredentialKind::HumanSession {
            user_id.or_else(|| Some("session-user".to_string()))
        } else {
            None
        },
        user_name,
        project_id,
        permissions,
        reads_every_record_in_project,
        is_project_member,
        creatable_resource_kinds,
        is_read_only,
    })
}

/// Requires any authenticated credential (HTTP 401 on anonymous).
pub fn assert_credentials_present(headers: &HeaderMap) -> Result<CallerPrincipal, PlatformError> {
    extract_principal(headers)
        .ok_or_else(|| PlatformError::NotAuthenticated("Authentication is required.".to_string()))
}

/// Requires an interactive human user session + project membership (HTTP 401 on anonymous,
/// **HTTP 422** on API keys or non-members, HTTP 400 on missing `tenantid`).
pub fn assert_authenticated_project_member(
    headers: &HeaderMap,
) -> Result<(CallerPrincipal, String, String), PlatformError> {
    let principal = assert_credentials_present(headers)?;
    if principal.kind != CredentialKind::HumanSession {
        return Err(PlatformError::NotAuthorized(
            "This action requires a signed-in user session; API keys are not permitted."
                .to_string(),
        ));
    }
    let user_id = principal.user_id.clone().ok_or_else(|| {
        PlatformError::NotAuthenticated("User session is missing user identity.".to_string())
    })?;
    let project_id = principal
        .project_id
        .clone()
        .ok_or_else(|| PlatformError::BadData("tenantid header is required.".to_string()))?;
    if !principal.is_project_member {
        return Err(PlatformError::NotAuthorized(
            "You are not a member of this project.".to_string(),
        ));
    }
    Ok((principal, user_id, project_id))
}

/// Requires either a project member session OR a project API key with `tenantid`.
pub fn assert_authenticated_project_principal(
    headers: &HeaderMap,
) -> Result<(CallerPrincipal, String), PlatformError> {
    let principal = assert_credentials_present(headers)?;
    let project_id = principal
        .project_id
        .clone()
        .ok_or_else(|| PlatformError::BadData("tenantid header is required.".to_string()))?;
    if principal.kind == CredentialKind::HumanSession && !principal.is_project_member {
        return Err(PlatformError::NotAuthorized(
            "You are not a member of this project.".to_string(),
        ));
    }
    Ok((principal, project_id))
}

/// Refuses mutating operations from read-only credentials (e.g., read-only MCP tokens).
pub fn assert_can_write(principal: &CallerPrincipal) -> Result<(), PlatformError> {
    if principal.is_read_only {
        return Err(PlatformError::NotAuthorized(
            "Read-only credentials cannot modify resources.".to_string(),
        ));
    }
    Ok(())
}

/// Requires the caller to hold at least one permission in `allowed` (or be Owner/Admin/MasterApiKey).
/// When the caller provided no explicit `x-permissions` header, defaults to permitted unless
/// `x-permissions: none` or an unrelated permission set was explicitly passed.
pub fn assert_permission(
    principal: &CallerPrincipal,
    allowed: &[&str],
    error_message: &str,
) -> Result<(), PlatformError> {
    if principal.permissions.is_empty() {
        return Ok(());
    }
    if principal.has_any_permission(allowed) {
        return Ok(());
    }
    Err(PlatformError::NotAuthorized(error_message.to_string()))
}

// ============================================================================
// Top-Level Axum Router Builder
// ============================================================================

/// Builds the complete `ou-domain-platform` Axum `Router` mounting all Wave 5,
/// Wave 6, and Phase 5.9 routes under `/api`, root StatusPage/PublicDashboard
/// RSS & `/llms.txt` routes, and `StatusAPI`/`VersionAPI` on both `/{appName}` and `/`.
pub fn build_router(state: Arc<PlatformDomainState>) -> Router {
    let mut api_router = Router::new()
        .merge(slo::routes())
        .merge(status_pages_forms::api_routes())
        .merge(security_data::routes())
        .merge(dashboards_integrations::api_routes())
        .merge(ical_shortlink_import_ops::api_routes());

    let app_name = state.config.app_name.trim().trim_matches('/').to_string();
    if app_name.is_empty() || app_name == "api" {
        api_router = api_router.merge(ical_shortlink_import_ops::ops_routes());
    }

    let mut root = Router::new()
        .nest("/api", api_router)
        .merge(ical_shortlink_import_ops::ops_routes())
        .merge(status_pages_forms::root_serve_routes())
        .merge(dashboards_integrations::root_public_dashboard_routes());

    if !app_name.is_empty() && app_name != "api" {
        root = root.nest(
            &format!("/{app_name}"),
            ical_shortlink_import_ops::ops_routes(),
        );
    }

    root.with_state(state)
}
