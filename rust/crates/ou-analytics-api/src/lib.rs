//! ClickHouse Analytics HTTP API crate (`ou-analytics-api`):
//! - `scope`: Tenant scoping, RBAC, `@OwnedThrough` scope registry (all 17 models),
//!   `LlmConversationPrivacy` enforcement, and `SnappedWindowCache` backed by `ou-cache`.
//! - `base_api`: Generic `BaseAnalyticsAPI` Axum router factory for all 15 CRUD
//!   ClickHouse models plus `AuditLog` and `CloudCost` subclass extensions.
//! - `telemetry_api`: Complete `/telemetry/*`, `/receiving-gaps`, and
//!   `/network-traffic/*` Axum routers.
//! - `promql_loki`: Recursive-descent PromQL (`/prometheus/api/v1/*`) and LogQL
//!   (`/loki/loki/api/v1/*`) query engines and Axum routers.

pub mod base_api;
pub mod promql_loki;
pub mod scope;
pub mod telemetry_api;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use scope::{ScopeError, SnappedWindowCache};
use serde_json::Value;
use std::sync::Arc;

/// Shared state passed to all `ou-analytics-api` Axum routers.
#[derive(Debug, Clone)]
pub struct AnalyticsApiState {
    /// ClickHouse HTTP client.
    pub client: ClickHouseClient,
    /// Window-snapped aggregate cache backed by `ou-cache`.
    pub cache: SnappedWindowCache,
    /// Default retention window (days) stamped on created rows with a `retentionDate` column.
    pub default_retention_days: i64,
}

impl AnalyticsApiState {
    /// Creates an `AnalyticsApiState` with an in-process `moka` cache and 15-day default retention.
    pub fn new(client: ClickHouseClient) -> Self {
        Self {
            client,
            cache: SnappedWindowCache::default(),
            default_retention_days: 15,
        }
    }

    /// Replaces the cache backend (e.g. with a Valkey-backed `SnappedWindowCache`).
    pub fn with_cache(mut self, cache: SnappedWindowCache) -> Self {
        self.cache = cache;
        self
    }
}

/// Wire-compliant HTTP error type for `ou-analytics-api` endpoints.
#[derive(Debug, thiserror::Error)]
pub enum AnalyticsApiError {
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
    fn into_response(self) -> Response {
        let code = self.exception_code();
        let envelope = build_error_response(
            code,
            &self.to_string(),
            ErrorField::Message,
            None,
            None,
            None,
        );
        let status =
            StatusCode::from_u16(envelope.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(Value::Object(envelope.body))).into_response()
    }
}

/// Builds the complete Axum router combining:
/// - `BaseAnalyticsAPI` (all 15 CRUD analytics models + `AuditLog` & `CloudCost` extensions)
/// - `TelemetryAPI` (all `/telemetry/*`, `/receiving-gaps`, and `/network-traffic/*` routes)
/// - `PromQL` (`/prometheus/api/v1/*`) & `LogQL` (`/loki/loki/api/v1/*`) routers
pub fn analytics_router(state: Arc<AnalyticsApiState>) -> Router {
    Router::new()
        .merge(base_api::build_base_analytics_router(Arc::clone(&state)))
        .merge(telemetry_api::build_telemetry_router(Arc::clone(&state)))
        .merge(promql_loki::build_promql_loki_router(state))
}
