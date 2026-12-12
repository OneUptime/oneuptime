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

pub mod caller;
pub mod dashboards_integrations;
pub mod ical_shortlink_import_ops;
pub mod security_data;
pub mod slo;
pub mod state;
pub mod status_pages_forms;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
pub use caller::{PlatformAuth, RequestHeaders};
use ou_db_pg::DatabaseRequestType;
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use serde_json::Value;
use state::{CallerPrincipal, CredentialKind, PlatformDomainState};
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
    /// A credential refused as Node refuses it: its exception code and message.
    #[error("{message}")]
    Refused {
        /// The exception Node answers with.
        code: ExceptionCode,
        /// Its message.
        message: String,
    },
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
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(
                        header::RETRY_AFTER,
                        HeaderValue::from(retry_after_secs.max(1)),
                    )],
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
                // The whole seconds the envelope gives as its retry-after: those above zero.
                let mut headers = HeaderMap::new();
                if let Some(secs) = retry_after_secs.filter(|s| *s > 0) {
                    headers.insert(header::RETRY_AFTER, HeaderValue::from(secs));
                }
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    headers,
                    Json(Value::Object(envelope.body)),
                )
                    .into_response()
            }
            Self::BadData(message) => error_envelope(ExceptionCode::BadDataException, &message),
            Self::NotAuthenticated(message) => {
                error_envelope(ExceptionCode::NotAuthenticatedException, &message)
            }
            Self::Forbidden(message) => error_envelope(ExceptionCode::ForbiddenException, &message),
            Self::NotFound(message) => error_envelope(ExceptionCode::NotFoundException, &message),
            Self::Conflict(message) => error_envelope(ExceptionCode::ConflictException, &message),
            Self::NotAuthorized(message) => {
                error_envelope(ExceptionCode::NotAuthorizedException, &message)
            }
            Self::Internal(message) => error_envelope(ExceptionCode::ServerException, &message),
            Self::Refused { code, message } => error_envelope(code, &message),
        }
    }
}

/// The OneUptime error envelope for `code`, with its status.
fn error_envelope(code: ExceptionCode, message: &str) -> Response {
    let envelope = build_error_response(code, message, ErrorField::Message, None, None, None);
    let status = StatusCode::from_u16(envelope.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(envelope.body))).into_response()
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

/// The caller the caller layer verified, or `None` if anonymous (or refused).
pub fn extract_principal(headers: &RequestHeaders) -> Option<CallerPrincipal> {
    headers.principal()
}

/// Requires any authenticated credential (HTTP 401 on anonymous; a refused
/// credential is answered with its refusal).
pub fn assert_credentials_present(
    headers: &RequestHeaders,
) -> Result<CallerPrincipal, PlatformError> {
    headers.require_principal()
}

/// Requires an interactive human user session + project membership (HTTP 401 on anonymous,
/// **HTTP 422** on API keys or non-members, HTTP 400 on missing `tenantid`).
pub fn assert_authenticated_project_member(
    headers: &RequestHeaders,
) -> Result<(CallerPrincipal, String, String), PlatformError> {
    let principal = assert_credentials_present(headers)?;
    // extract_principal names a user for a session, and for nothing else.
    let Some(user_id) = principal.user_id.clone() else {
        return Err(PlatformError::NotAuthorized(
            "This action requires a signed-in user session; API keys are not permitted."
                .to_string(),
        ));
    };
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
    headers: &RequestHeaders,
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

/// Whether a read of `table_name` in `project_id` made as the caller (Node's
/// `findOneBy` with their props, behind `UserMiddleware.getUserMiddleware`)
/// could find anything: they are a member of that project who may read the
/// table. A refused credential is refused, as the middleware refuses it.
pub fn caller_reads_in_project(
    headers: &RequestHeaders,
    project_id: &str,
    table_name: &str,
) -> Result<bool, PlatformError> {
    Ok(headers.caller()?.is_some_and(|principal| {
        principal.project_id.as_deref() == Some(project_id)
            && principal.is_project_member
            && principal.may(table_name, DatabaseRequestType::Read)
    }))
}

/// Requires the caller to be allowed `op` on records of `table_name`
/// (`CommonAPI.assertCanReadTable` and its kin), refused with `error_message`
/// (HTTP 422) otherwise.
pub fn assert_table_permission(
    principal: &CallerPrincipal,
    table_name: &str,
    op: DatabaseRequestType,
    error_message: &str,
) -> Result<(), PlatformError> {
    if principal.may(table_name, op) {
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
///
/// Every route tells its caller apart with `auth` (see [`caller`]).
pub fn build_router(state: Arc<PlatformDomainState>, auth: PlatformAuth) -> Router {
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

    caller::with_callers(root, auth).with_state(state)
}
