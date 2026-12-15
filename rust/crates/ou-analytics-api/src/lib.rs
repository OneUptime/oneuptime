//! ClickHouse Analytics HTTP API crate (`ou-analytics-api`):
//! - `caller`: Who is calling, resolved from the request's credentials
//!   (`UserMiddleware.getUserMiddleware`), never from headers a client writes.
//! - `scope`: Tenant scoping, RBAC, `@OwnedThrough` scope registry (all 17 models),
//!   `LlmConversationPrivacy` enforcement, and `SnappedWindowCache` backed by `ou-cache`.
//! - `base_api`: Generic `BaseAnalyticsAPI` Axum router factory for all 15 CRUD
//!   ClickHouse models plus `AuditLog` and `CloudCost` subclass extensions.
//! - `telemetry_api`: Complete `/telemetry/*` and `/network-traffic/*` Axum
//!   routers.
//! - `promql_loki`: Recursive-descent PromQL (`/prometheus/api/v1/*`) and LogQL
//!   (`/loki/loki/api/v1/*`) query engines and Axum routers.

pub mod audit_log_access;
pub mod base_api;
pub mod caller;
pub mod promql_loki;
pub mod read_scope;
pub mod scope;
pub mod telemetry_api;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use caller::CallerResolver;
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use scope::{ScopeError, SnappedWindowCache};
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;

/// Shared state passed to all `ou-analytics-api` Axum routers.
#[derive(Clone)]
pub struct AnalyticsApiState {
    /// ClickHouse HTTP client.
    pub client: ClickHouseClient,
    /// Window-snapped aggregate cache backed by `ou-cache`.
    pub cache: SnappedWindowCache,
    /// Default retention window (days) stamped on created rows with a `retentionDate` column.
    pub default_retention_days: i64,
    /// Optional explicit PostgreSQL pool (overrides `callers.pg_pool()`).
    pg_pool: Option<PgPool>,
    /// Who is calling each route.
    callers: Arc<dyn CallerResolver>,
}

/// The caller resolver holds the secrets sessions are signed with: it is not printed.
impl std::fmt::Debug for AnalyticsApiState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnalyticsApiState")
            .field("client", &self.client)
            .field("cache", &self.cache)
            .field("default_retention_days", &self.default_retention_days)
            .finish_non_exhaustive()
    }
}

impl AnalyticsApiState {
    /// Creates an `AnalyticsApiState` with an in-process `moka` cache and 15-day default
    /// retention, telling callers apart with `callers` (see [`caller::AuthenticatedCallers`]).
    pub fn new(client: ClickHouseClient, callers: Arc<dyn CallerResolver>) -> Self {
        Self {
            client,
            cache: SnappedWindowCache::default(),
            default_retention_days: 15,
            pg_pool: None,
            callers,
        }
    }

    /// Replaces the cache backend (e.g. with a Valkey-backed `SnappedWindowCache`).
    pub fn with_cache(mut self, cache: SnappedWindowCache) -> Self {
        self.cache = cache;
        self
    }

    /// Configures an explicit PostgreSQL pool for routes that consult PostgreSQL
    /// (such as audit log per-record authorization and related-record names).
    pub fn with_pg_pool(mut self, pool: PgPool) -> Self {
        self.pg_pool = Some(pool);
        self
    }

    /// Returns the PostgreSQL pool attached to this state or its caller resolver.
    pub fn pg_pool(&self) -> Option<&PgPool> {
        self.pg_pool.as_ref().or_else(|| self.callers.pg_pool())
    }
}

/// Wire-compliant HTTP error type for `ou-analytics-api` endpoints.
#[derive(Debug, Clone, thiserror::Error)]
pub enum AnalyticsApiError {
    /// A refusal met while telling who is calling, with its own code
    /// (`UserMiddleware`'s 401, 402, 403, 405, 406, ...).
    #[error("{1}")]
    Refused(ExceptionCode, String),
    /// HTTP 400 Bad Data.
    #[error("{0}")]
    BadData(String),
    /// HTTP 401 Not Authenticated.
    #[error("{0}")]
    NotAuthenticated(String),
    /// HTTP 404 Not Found.
    #[error("{0}")]
    NotFound(String),
    /// HTTP 422 Not Authorized (OneUptime convention).
    #[error("{0}")]
    NotAuthorized(String),
    /// HTTP 504 Query Timeout.
    #[error("{0}")]
    Timeout(String),
    /// HTTP 500 Internal Server Error.
    #[error("{0}")]
    Internal(String),
}

impl AnalyticsApiError {
    /// Matching OneUptime `ExceptionCode`.
    pub const fn exception_code(&self) -> ExceptionCode {
        match self {
            Self::Refused(code, _) => *code,
            Self::BadData(_) => ExceptionCode::BadDataException,
            Self::NotAuthenticated(_) => ExceptionCode::NotAuthenticatedException,
            Self::NotFound(_) => ExceptionCode::NotFoundException,
            Self::NotAuthorized(_) => ExceptionCode::NotAuthorizedException,
            Self::Timeout(_) => ExceptionCode::QueryTimeoutException,
            Self::Internal(_) => ExceptionCode::ServerException,
        }
    }
}

impl From<ScopeError> for AnalyticsApiError {
    fn from(err: ScopeError) -> Self {
        match err {
            ScopeError::BadData(m) => Self::BadData(m),
            ScopeError::NotAuthenticated(m) => Self::NotAuthenticated(m),
            ScopeError::NotAuthorized(m) => Self::NotAuthorized(m),
        }
    }
}

impl From<ClickHouseError> for AnalyticsApiError {
    fn from(err: ClickHouseError) -> Self {
        match err {
            ClickHouseError::Timeout(m) => Self::Timeout(format!(
                "This query took longer than allowed and was stopped before it finished. Try a shorter time range or more specific filters. ({m})"
            )),
            ClickHouseError::BadQuery(m) => Self::BadData(m),
            other => Self::Internal(other.to_string()),
        }
    }
}

impl IntoResponse for AnalyticsApiError {
    /// A `TelemetryAPI` route's answer. What the route refuses itself is in
    /// "message", as its `Response.sendErrorResponse` sends it. A failure,
    /// a query that failed or ran out of time, is in "error", as the route's
    /// `next(err)` reaches Node's error handler.
    fn into_response(self) -> Response {
        let field = match self {
            Self::Internal(_) | Self::Timeout(_) => ErrorField::Error,
            _ => ErrorField::Message,
        };
        self.into_response_in(field)
    }
}

impl AnalyticsApiError {
    /// The refusal's answer, its text in `field`.
    fn into_response_in(self, field: ErrorField) -> Response {
        let code = self.exception_code();
        let message = match &self {
            // Node keeps what it cannot explain in its log and answers the
            // unexplained-error sentence (`sendUnexplainedError`): the
            // detail names the database, its queries and where it runs.
            Self::Internal(detail) => {
                tracing::error!(error = %detail, "an analytics request failed");
                String::new()
            }
            other => other.to_string(),
        };
        let envelope = build_error_response(code, &message, field, None, None, None);
        let status =
            StatusCode::from_u16(envelope.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(Value::Object(envelope.body))).into_response()
    }
}

/// Builds the complete Axum router combining:
/// - `BaseAnalyticsAPI` (all 15 CRUD analytics models + `AuditLog` & `CloudCost` extensions)
/// - `TelemetryAPI` (all `/telemetry/*` and `/network-traffic/*` routes)
/// - `PromQL` (`/prometheus/api/v1/*`) & `LogQL` (`/loki/loki/api/v1/*`) routers
pub fn analytics_router(state: Arc<AnalyticsApiState>) -> Router {
    Router::new()
        .merge(base_api::build_base_analytics_router(Arc::clone(&state)))
        .merge(telemetry_api::build_telemetry_router(Arc::clone(&state)))
        .merge(promql_loki::build_promql_loki_router(state))
}

/// A failure a Prometheus or Loki route cannot explain, answered as Node's
/// `next(error)` is (`sendUnexplainedError`): 500 and a sentence that names no
/// detail, the detail kept in the log.
pub(crate) fn unexplained_failure(detail: &dyn std::fmt::Display) -> Response {
    tracing::error!(error = %detail, "a compatible query failed");
    let envelope = build_error_response(
        ExceptionCode::ServerException,
        "",
        ErrorField::Error,
        None,
        None,
        None,
    );
    let status = StatusCode::from_u16(envelope.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(envelope.body))).into_response()
}

/// An error a BaseAnalyticsAPI route hands to Node's `next(err)`, which
/// `expressErrorHandler` answers in `error`; `UserMiddleware`'s own refusals
/// (`Response.sendErrorResponse`) answer in `message`.
#[derive(Debug)]
pub(crate) struct RouteError(AnalyticsApiError);

impl<E: Into<AnalyticsApiError>> From<E> for RouteError {
    fn from(err: E) -> Self {
        Self(err.into())
    }
}

impl IntoResponse for RouteError {
    fn into_response(self) -> Response {
        let field = match self.0 {
            AnalyticsApiError::Refused(..) => ErrorField::Message,
            _ => ErrorField::Error,
        };
        self.0.into_response_in(field)
    }
}
