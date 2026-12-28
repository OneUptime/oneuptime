//! ClickHouse Analytics HTTP API crate (`ou-analytics-api`):
//! - `caller`: Who is calling, resolved from the request's credentials
//!   (`UserMiddleware.getUserMiddleware`), never from headers a client writes.
//! - `scope`: Tenant scoping, RBAC, `@OwnedThrough` scope registry (all 19 models),
//!   `LlmConversationPrivacy` enforcement, and `SnappedWindowCache` backed by `ou-cache`.
//! - `base_api`: Generic `BaseAnalyticsAPI` Axum router factory for all 15 CRUD
//!   ClickHouse models plus `AuditLog` and `CloudCost` subclass extensions.
//! - `in_process`: The routes asked by the server itself, for someone it has told apart.
//! - `reads`: The same rows read for someone the server acts for, under their permissions.
//! - `entity_activity`: How active a host, a user or an address was in the security events.
//! - `telemetry_api`: Complete `/telemetry/*` and `/network-traffic/*` Axum
//!   routers.
//! - `telemetry_filter_sql`: A drop filter's query as a ClickHouse condition that matches what
//!   ingest matches.
//! - `promql_check`: Whether PromQL is a query this server runs as written, and why
//!   not (Node's `findPromQLImportProblem` and its parser's type rules).
//! - `promql_loki`: Recursive-descent PromQL (`/prometheus/api/v1/*`) and LogQL
//!   (`/loki/loki/api/v1/*`) query engines and Axum routers.

mod audience_scope;
pub mod audit_log_access;
pub mod base_api;
pub mod caller;
pub mod change_event_retention;
pub mod cloud_cost;
pub mod compatible_query_limit;
pub mod created_row_retention;
mod created_row_values;
pub mod created_rows;
pub mod entity_activity;
pub mod exception_search_hooks;
pub mod hashed_address;
pub mod in_process;
mod kept_lists;
pub mod llm_conversations;
pub mod metric_baseline;
pub(crate) mod network_traffic;
pub mod network_traffic_api;
pub mod pprof;
pub mod product_analytics_api;
mod profile_trees;
pub mod profiles_api;
pub mod promql_check;
pub mod promql_loki;
pub mod query_rewrites;
pub mod read_scope;
pub mod reads;
pub mod scope;
pub mod session_replay;
mod shared_reads;
pub mod source_maps;
mod switched_off;
pub mod telemetry_ai;
pub mod telemetry_api;
pub mod telemetry_exception_ai;
pub mod telemetry_exception_api;
pub mod telemetry_filter_sql;

use axum::extract::Request;
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::{Json, Router};
use caller::CallerResolver;
use kept_lists::KeptLists;
use ou_config::ClickHouseSettings;
use ou_db_ch::{
    ClickHouseClient, ClickHouseError, CLICKHOUSE_AWAY_MESSAGE, CLICKHOUSE_AWAY_RETRY_AFTER_SECONDS,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::InteractionProps;
use ou_security::ClientIpResolver;
use ou_wire::{
    build_error_response, is_valid_request_id, ErrorField, ExceptionCode, HEADER_REQUEST_ID,
};
use scope::{ScopeError, SnappedWindowCache, TelemetryReadScope};
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;

/// Default maximum bytes of source maps loaded in one resolve-stack-trace request
/// (512 MiB, Node's `SOURCE_MAP_MAX_BYTES_PER_RESOLVE` default).
pub const DEFAULT_SOURCE_MAP_MAX_BYTES_PER_RESOLVE: usize =
    ou_telemetry::source_maps::DEFAULT_MAX_BYTES_PER_RESOLVE;

tokio::task_local! {
    static CURRENT_REQUEST_ID: Option<String>;
}

/// Extracts and validates the caller's `x-request-id` header (`HEADER_REQUEST_ID`)
/// matching `ou-base-api::auth::extract_request_id`: requires a single header value
/// passing `ou_wire::is_valid_request_id`.
pub fn extract_request_id(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(HEADER_REQUEST_ID).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    let trimmed = first.to_str().ok()?.trim();
    is_valid_request_id(trimmed).then(|| trimmed.to_string())
}

/// Returns the active validated request id for the current async request task, if any.
pub(crate) fn current_request_id() -> Option<String> {
    CURRENT_REQUEST_ID.try_with(Clone::clone).ok().flatten()
}

/// Axum middleware that binds the validated `HEADER_REQUEST_ID` to the current
/// async task so every error response (`AnalyticsApiError`, `RouteError`,
/// `unexplained_failure`) includes `"reference"` on unexplained 500s (#14129).
pub(crate) async fn attach_request_id(request: Request, next: Next) -> Response {
    let req_id = extract_request_id(request.headers());
    CURRENT_REQUEST_ID.scope(req_id, next.run(request)).await
}

/// Publishes realtime create events for analytics (ClickHouse) models that declare
/// `enableRealtimeEventsOn: { create: true }` (such as `ExceptionItemV3`), without
/// coupling `ou-analytics-api` directly to `ou-realtime`.
pub trait AnalyticsRealtimeEmitter: Send + Sync + std::fmt::Debug {
    /// Emits a create event for `record_id` in `table` under `tenant_id`, carrying the
    /// record's optional owner resource ID (e.g. `serviceId` for `ExceptionItemV3`).
    fn emit_create(&self, table: &str, tenant_id: &str, record_id: &str, owner_id: Option<&str>);
}

/// Shared state passed to all `ou-analytics-api` Axum routers.
#[derive(Clone)]
pub struct AnalyticsApiState {
    /// ClickHouse HTTP client.
    pub client: ClickHouseClient,
    /// The cluster the telemetry's tables are on (`CLICKHOUSE_CLUSTER_NAME`).
    clickhouse_cluster: String,
    /// Window-snapped aggregate cache backed by `ou-cache`.
    pub cache: SnappedWindowCache,
    /// The retention window (days) a created row with a `retentionDate` column is stamped with
    /// where the route has no PostgreSQL to read its table's retention from; with one, each
    /// table's service gives its own ([`crate::created_row_retention`]).
    pub default_retention_days: i64,
    /// Optional explicit PostgreSQL pool (overrides `callers.pg_pool()`).
    pg_pool: Option<PgPool>,
    /// The key hashes are made with (`ENCRYPTION_SECRET`), as `ou-app` reads it.
    encryption_secret: Option<String>,
    /// The key a rotation replaces (`ENCRYPTION_SECRET_PREVIOUS`), as `ou-app` reads it.
    previous_encryption_secret: Option<String>,
    /// Maximum cumulative source map bytes loaded per stack-trace resolve request.
    source_map_max_bytes: usize,
    /// Who is calling each route.
    callers: Arc<dyn CallerResolver>,
    /// How many Prometheus- and Loki-compatible queries each project may send a minute
    /// (`CompatibleQueryRateLimit`); `None` counts nothing.
    compatible_query_limit: Option<Arc<compatible_query_limit::CompatibleQueryRateLimit>>,
    /// Where the writes these routes make for a person round the database's hooks are recorded
    /// (Node's `AuditLogService`): the Enterprise audit log; none on the Community Edition.
    audit_log: Option<Arc<dyn ou_db_pg::AuditEmitter>>,
    /// Where newly created analytics rows that enable realtime events (e.g. `ExceptionItemV3`)
    /// are announced to live dashboard subscribers (`AnalyticsDatabaseService.onTriggerRealtime`).
    realtime_emitter: Option<Arc<dyn AnalyticsRealtimeEmitter>>,
    /// Whether billing plan gates are enforced (`BILLING_ENABLED`, Node's `IsBillingEnabled`).
    is_billing_enabled: bool,
    /// Which products a server admin switched off; without it none is.
    server_products: Option<ServerProducts>,
    /// Per-project daily byte budget for RUM session replay (`SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`).
    session_replay_daily_byte_limit: u64,
    /// Finds the address a request came from behind the trusted proxies (`TRUSTED_PROXY_HOPS`).
    client_ip: ClientIpResolver,
    /// The metrics each project's catalogue lists, as PromQL's names are read by.
    stored_metrics: promql_loki::StoredMetricsCache,
    /// The lists people choose from, kept in [`Self::cache`].
    lists: KeptLists,
    /// The answers to Prometheus- and Loki-compatible queries that are being worked out.
    shared_answers: promql_loki::SharedAnswers,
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
        let env = ou_config::EnvSource::from_process_env().unwrap_or_default();
        let source_map_max_bytes = ou_telemetry::source_maps::max_bytes_per_resolve_from_env(&env);
        let is_billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut Vec::new());
        let session_replay_daily_byte_limit =
            session_replay::session_replay_daily_byte_limit_from_env(&env);
        Self {
            client,
            clickhouse_cluster: ClickHouseSettings::cluster_of(&env),
            cache: SnappedWindowCache::default(),
            default_retention_days: 15,
            pg_pool: None,
            encryption_secret: None,
            previous_encryption_secret: None,
            source_map_max_bytes,
            callers,
            compatible_query_limit: None,
            audit_log: None,
            realtime_emitter: None,
            is_billing_enabled,
            server_products: None,
            session_replay_daily_byte_limit,
            client_ip: ClientIpResolver::from_env(&env),
            stored_metrics: promql_loki::StoredMetricsCache::default(),
            lists: KeptLists::default(),
            shared_answers: promql_loki::SharedAnswers::default(),
        }
    }

    /// The cluster the telemetry's tables are on: a row is changed or deleted on each of its
    /// servers, as any of them may hold it.
    pub(crate) fn clickhouse_cluster(&self) -> &str {
        &self.clickhouse_cluster
    }

    /// Overrides the per-project daily byte budget for session replay
    /// (`SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`).
    pub fn with_session_replay_daily_byte_limit(mut self, limit: u64) -> Self {
        self.session_replay_daily_byte_limit = limit.max(1);
        self
    }

    /// Returns the per-project daily byte budget for session replay.
    pub const fn session_replay_daily_byte_limit(&self) -> u64 {
        self.session_replay_daily_byte_limit
    }

    /// Overrides whether billing plan gates are enforced (`BILLING_ENABLED`).
    pub fn with_billing_enabled(mut self, enabled: bool) -> Self {
        self.is_billing_enabled = enabled;
        self
    }

    /// Returns whether billing plan gates are enforced (`BILLING_ENABLED`).
    pub const fn is_billing_enabled(&self) -> bool {
        self.is_billing_enabled
    }

    /// Announces newly created rows of realtime-enabled analytics tables on `emitter`.
    pub fn with_realtime_emitter(
        mut self,
        emitter: Option<Arc<dyn AnalyticsRealtimeEmitter>>,
    ) -> Self {
        self.realtime_emitter = emitter;
        self
    }

    /// Where newly created rows of realtime-enabled analytics tables are announced.
    pub fn realtime_emitter(&self) -> Option<&dyn AnalyticsRealtimeEmitter> {
        self.realtime_emitter.as_deref()
    }

    /// Records the writes these routes make for a person round the database's hooks - a merge
    /// of exceptions - in `audit_log`.
    pub fn with_audit_log(mut self, audit_log: Option<Arc<dyn ou_db_pg::AuditEmitter>>) -> Self {
        self.audit_log = audit_log;
        self
    }

    /// Where the writes these routes make for a person round the database's hooks are recorded.
    pub fn audit_log(&self) -> Option<&dyn ou_db_pg::AuditEmitter> {
        self.audit_log.as_deref()
    }

    /// Holds each project's Prometheus- and Loki-compatible queries to `limit`.
    pub fn with_compatible_query_limit(
        mut self,
        limit: Arc<compatible_query_limit::CompatibleQueryRateLimit>,
    ) -> Self {
        self.compatible_query_limit = Some(limit);
        self
    }

    /// What each project's Prometheus- and Loki-compatible queries are held to, if anything.
    pub fn compatible_query_limit(
        &self,
    ) -> Option<&compatible_query_limit::CompatibleQueryRateLimit> {
        self.compatible_query_limit.as_deref()
    }

    /// Replaces the cache backend (e.g. with a Valkey-backed `SnappedWindowCache`).
    pub fn with_cache(mut self, cache: SnappedWindowCache) -> Self {
        self.lists = KeptLists::new(cache.clone());
        self.cache = cache;
        self
    }

    /// Configures an explicit PostgreSQL pool for routes that consult PostgreSQL
    /// (such as audit log per-record authorization and related-record names).
    pub fn with_pg_pool(mut self, pool: PgPool) -> Self {
        self.pg_pool = Some(pool);
        self
    }

    /// Configures the encryption secret (used by `SessionReplayTargeting` and
    /// `ScrubHashToken`), as `ou_config::EnvSource::encryption_secret` reads it.
    pub fn with_encryption_secret(mut self, secret: impl Into<String>) -> Self {
        self.encryption_secret = Some(secret.into());
        self
    }

    /// Configures the key a rotation replaces, so what was hashed with it is
    /// still found while the rotation is under way, as
    /// `ou_config::EnvSource::previous_encryption_secret` reads it.
    pub fn with_previous_encryption_secret(mut self, previous: Option<String>) -> Self {
        self.previous_encryption_secret = previous.filter(|previous| !previous.is_empty());
        self
    }

    /// Configures the maximum source-map byte budget per resolve-stack-trace call.
    pub fn with_source_map_max_bytes(mut self, max_bytes: usize) -> Self {
        self.source_map_max_bytes = max_bytes.max(1);
        self
    }

    /// The project a request with `headers` reads, and whose rows of `table` it may read there,
    /// refused as a route of that telemetry refuses it: for a read made in process that no route
    /// makes, which holds itself to it.
    pub async fn read_scope_of(
        &self,
        headers: HeaderMap,
        table: &str,
    ) -> Result<(String, TelemetryReadScope), AnalyticsApiError> {
        telemetry_api::authorize_guarded_read(
            &caller::RequestCaller::of_headers(headers, self),
            None,
            table,
            "The credential names no project to read.",
        )
        .await
    }

    /// [`Self::read_scope_of`] for `props`: somebody the server has told apart already.
    pub async fn read_scope_for(
        &self,
        props: &InteractionProps,
        table: &str,
    ) -> Result<(String, TelemetryReadScope), AnalyticsApiError> {
        reads::read_scope_for(self, props, table).await
    }

    /// Returns the PostgreSQL pool attached to this state or its caller resolver.
    pub fn pg_pool(&self) -> Option<&PgPool> {
        self.pg_pool.as_ref().or_else(|| self.callers.pg_pool())
    }

    /// Returns the encryption secret the server configured (empty when none
    /// was). Never read from the environment here: `ou-app` hands on the one
    /// key `ou_config::EnvSource` reads, from `ENCRYPTION_SECRET` or the file
    /// `ENCRYPTION_SECRET_FILE` names, so every reader hashes with the same key.
    pub fn encryption_secret(&self) -> String {
        self.encryption_secret.clone().unwrap_or_default()
    }

    /// Returns the key a rotation replaces, as the server configured it.
    pub fn previous_encryption_secret(&self) -> Option<String> {
        self.previous_encryption_secret.clone()
    }

    /// Returns the per-request byte budget for source-map loading.
    pub fn source_map_max_bytes(&self) -> usize {
        self.source_map_max_bytes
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
    /// HTTP 400: the query reads, or answers, more than one query may.
    #[error("{0}")]
    TooLarge(String),
    /// HTTP 503 with `Retry-After`: ClickHouse does not answer.
    #[error("{0}")]
    Unavailable(String),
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
            Self::TooLarge(_) => ExceptionCode::BadDataException,
            Self::Unavailable(_) => ExceptionCode::ServiceUnavailableException,
            Self::Internal(_) => ExceptionCode::ServerException,
        }
    }
}

impl From<ScopeError> for AnalyticsApiError {
    fn from(err: ScopeError) -> Self {
        match err {
            ScopeError::BadData(m) => Self::BadData(m),
            ScopeError::NotAuthenticated(m) => Self::NotAuthenticated(m),
            ScopeError::PaymentRequired(m) => {
                Self::Refused(ExceptionCode::PaymentRequiredException, m)
            }
            ScopeError::NotAuthorized(m) => Self::NotAuthorized(m),
        }
    }
}

impl From<ClickHouseError> for AnalyticsApiError {
    fn from(err: ClickHouseError) -> Self {
        match err {
            ClickHouseError::Timeout(m) => Self::Timeout(m),
            ClickHouseError::TooLarge { message, .. } => Self::TooLarge(message),
            ClickHouseError::Away(detail) => {
                tracing::warn!(error = %detail, "ClickHouse did not answer a read");
                Self::Unavailable(CLICKHOUSE_AWAY_MESSAGE.to_string())
            }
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
            Self::Internal(_) | Self::Timeout(_) | Self::TooLarge(_) | Self::Unavailable(_) => {
                ErrorField::Error
            }
            _ => ErrorField::Message,
        };
        let req_id = current_request_id();
        self.into_response_in(field, req_id.as_deref())
    }
}

impl AnalyticsApiError {
    /// The refusal's answer, its text in `field`, attaching `"reference"` on
    /// unexplained 500s whenever `request_id` (or the active request's
    /// validated `HEADER_REQUEST_ID`) yields an 8-hex reference (#14129).
    pub fn into_response_in(self, field: ErrorField, request_id: Option<&str>) -> Response {
        let code = self.exception_code();
        let active_req_id = request_id
            .map(ToString::to_string)
            .or_else(current_request_id);
        let message = match &self {
            // Node keeps what it cannot explain in its log and answers the
            // unexplained-error sentence (`sendUnexplainedError`): the
            // detail names the database, its queries and where it runs.
            Self::Internal(detail) => {
                tracing::error!(
                    error = %detail,
                    request_id = active_req_id.as_deref().unwrap_or(""),
                    "an analytics request failed"
                );
                String::new()
            }
            other => other.to_string(),
        };
        let retry_after = matches!(self, Self::Unavailable(_))
            .then_some(f64::from(CLICKHOUSE_AWAY_RETRY_AFTER_SECONDS));
        let envelope = build_error_response(
            code,
            &message,
            field,
            None,
            active_req_id.as_deref(),
            retry_after,
        );
        let status =
            StatusCode::from_u16(envelope.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let retry_after = envelope
            .retry_after
            .map(|after| (header::RETRY_AFTER, after));
        (
            status,
            AppendHeaders(retry_after),
            Json(Value::Object(envelope.body)),
        )
            .into_response()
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
        .merge(telemetry_exception_api::build_telemetry_exception_router(
            Arc::clone(&state),
        ))
        .merge(promql_loki::build_promql_loki_router(state))
        .layer(middleware::from_fn(attach_request_id))
}

/// A failure a Prometheus or Loki route cannot explain, answered as Node's
/// `next(error)` is (`sendUnexplainedError`): 500 and a sentence that names no
/// detail, the detail kept in the log, with `"reference"` when a validated
/// `HEADER_REQUEST_ID` is present (#14129).
pub(crate) fn unexplained_failure(
    detail: &dyn std::fmt::Display,
    request_id: Option<&str>,
) -> Response {
    let active_req_id = request_id
        .map(ToString::to_string)
        .or_else(current_request_id);
    tracing::error!(
        error = %detail,
        request_id = active_req_id.as_deref().unwrap_or(""),
        "a compatible query failed"
    );
    let envelope = build_error_response(
        ExceptionCode::ServerException,
        "",
        ErrorField::Error,
        None,
        active_req_id.as_deref(),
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
        let field = match &self.0 {
            AnalyticsApiError::Refused(ExceptionCode::PaymentRequiredException, _) => {
                ErrorField::Error
            }
            AnalyticsApiError::Refused(..) => ErrorField::Message,
            _ => ErrorField::Error,
        };
        let req_id = current_request_id();
        self.0.into_response_in(field, req_id.as_deref())
    }
}
