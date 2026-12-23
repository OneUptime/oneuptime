//! What Node's StatusAPI says of the datastores.
//!
//! `/status/ready` is ready once the boot has finished and PostgreSQL and
//! Valkey answer (Node's `readyCheck`: not ClickHouse); the runtime's probe
//! asks [`Health::ready_check`], which reads what [`Health::watch`] last
//! found. `/status/database`, `/status/global-cache` and
//! `/status/analytics-database` (and their `/api/` twins) ask the datastore
//! itself, as Node's do.

use ou_runtime::faults::caught;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_ch::ClickHouseClient;
use ou_runtime::app_metrics::health::{record_dependency_check, Dependency};
use ou_runtime::HealthCheckFn;
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::sync::watch;

use crate::boot::Boot;
use crate::datastores::{describe_postgres_tls_error_with_info, Datastores, PostgresTlsInfo};

/// How long one datastore check may take.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// The key a Valkey check reads: nothing writes it.
const CACHE_CHECK_KEY: &str = "oneuptime:status:global-cache";

/// The datastores' checks, and what the last ones found.
#[derive(Debug, Clone)]
pub struct Health {
    postgres: PgPool,
    postgres_tls: PostgresTlsInfo,
    clickhouse: ClickHouseClient,
    cache: Option<Arc<ValkeyCacheBackend>>,
    board: Arc<Board>,
}

/// What the last checks found: `None` when the datastore answered.
#[derive(Debug)]
struct Board {
    postgres: watch::Sender<Option<String>>,
    cache: watch::Sender<Option<String>>,
}

impl Health {
    /// Checks for `datastores`; until the first ones run, PostgreSQL (and
    /// Valkey, when there is one) count as not answering.
    pub fn new(datastores: &Datastores) -> Self {
        let not_checked = || Some("not checked yet".to_string());
        Self {
            postgres: datastores.postgres.clone(),
            postgres_tls: datastores.postgres_tls.clone(),
            clickhouse: datastores.clickhouse.clone(),
            cache: datastores.cache.clone(),
            board: Arc::new(Board {
                postgres: watch::Sender::new(not_checked()),
                cache: watch::Sender::new(datastores.cache.as_ref().and_then(|_| not_checked())),
            }),
        }
    }

    /// Checks PostgreSQL and Valkey now and every `interval` after, for
    /// [`Health::ready_check`].
    pub fn watch(&self, interval: Duration) {
        let health = self.clone();
        tokio::spawn(async move {
            loop {
                // A check that panics is logged, and the next one looks again.
                let _ = caught(health.check_now()).await;
                tokio::time::sleep(interval).await;
            }
        });
    }

    /// Checks PostgreSQL and Valkey once, and keeps what they answered.
    pub async fn check_now(&self) {
        let postgres = check_postgres_with_tls(&self.postgres, &self.postgres_tls)
            .await
            .err();
        let cache = check_cache(self.cache.as_deref()).await.err();
        self.board.postgres.send_replace(postgres);
        self.board.cache.send_replace(cache);
    }

    /// `/status/ready`'s check: the boot has finished, and the last checks
    /// found PostgreSQL and Valkey answering.
    pub fn ready_check(&self, boot: &Boot) -> HealthCheckFn {
        let board = Arc::clone(&self.board);
        let boot = boot.clone();
        Arc::new(move || {
            if let Some(waiting_for) = boot.waiting_for() {
                return Err(format!("The server is starting: {waiting_for}."));
            }
            if let Some(error) = board.postgres.borrow().as_ref() {
                return Err(format!("PostgreSQL is not ready: {error}"));
            }
            if let Some(error) = board.cache.borrow().as_ref() {
                return Err(format!("Valkey is not ready: {error}"));
            }
            Ok(())
        })
    }

    /// Node's datastore checks, at `/status/...` and `/api/status/...`.
    pub fn routes(&self) -> Router {
        let mut router = Router::new();
        for prefix in ["", "/api"] {
            router = router
                .route(&format!("{prefix}/status/database"), get(database_status))
                .route(
                    &format!("{prefix}/status/global-cache"),
                    get(global_cache_status),
                )
                .route(
                    &format!("{prefix}/status/analytics-database"),
                    get(analytics_database_status),
                );
        }
        router.with_state(self.clone())
    }
}

/// What `future` finished with, or that it did not finish within `limit`.
pub async fn within<T, E: std::fmt::Display>(
    limit: Duration,
    future: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, String> {
    tokio::time::timeout(limit, future)
        .await
        .map_err(|_| "it did not answer in time".to_string())?
        .map_err(|error| error.to_string())
}

/// Asks PostgreSQL for `SELECT 1`.
pub async fn check_postgres(pool: &PgPool) -> Result<(), String> {
    within(CHECK_TIMEOUT, sqlx::query("SELECT 1").execute(pool))
        .await
        .map(|_| ())
}

/// Asks PostgreSQL for `SELECT 1`, logging and returning the structured TLS
/// verification explanation whenever certificate verification fails (`#14274`).
pub async fn check_postgres_with_tls(pool: &PgPool, tls: &PostgresTlsInfo) -> Result<(), String> {
    match tokio::time::timeout(CHECK_TIMEOUT, sqlx::query("SELECT 1").execute(pool)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => {
            if let Some(explained) = describe_postgres_tls_error_with_info(&error, tls) {
                tracing::error!("{explained}");
                Err(explained)
            } else {
                Err(error.to_string())
            }
        }
        Err(_) => Err("it did not answer in time".to_string()),
    }
}

/// Reads a key from Valkey; without a Valkey there is nothing to check.
pub async fn check_cache(cache: Option<&ValkeyCacheBackend>) -> Result<(), String> {
    match cache {
        Some(cache) => within(CHECK_TIMEOUT, cache.get(CACHE_CHECK_KEY))
            .await
            .map(|_| ()),
        None => Ok(()),
    }
}

/// Pings ClickHouse.
pub async fn check_clickhouse(client: &ClickHouseClient) -> Result<(), String> {
    within(CHECK_TIMEOUT, client.ping()).await
}

async fn database_status(axum::extract::State(health): axum::extract::State<Health>) -> Response {
    answer(
        Dependency::Database,
        check_postgres_with_tls(&health.postgres, &health.postgres_tls).await,
        "Database is not connected",
    )
}

async fn global_cache_status(
    axum::extract::State(health): axum::extract::State<Health>,
) -> Response {
    answer(
        Dependency::GlobalCache,
        check_cache(health.cache.as_deref()).await,
        "Global cache is not connected",
    )
}

async fn analytics_database_status(
    axum::extract::State(health): axum::extract::State<Health>,
) -> Response {
    answer(
        Dependency::AnalyticsDatabase,
        check_clickhouse(&health.clickhouse).await,
        "Analytics database is not connected",
    )
}

/// `{"status": "ok"}`, or Node's error answer naming the datastore (the
/// detail goes to the log: the route is open to anyone), each counted in
/// `status.dependency.check.count` by `dependency` and outcome.
fn answer(dependency: Dependency, result: Result<(), String>, refusal: &str) -> Response {
    record_dependency_check(dependency, result.is_ok());
    match result {
        Ok(()) => (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response(),
        Err(detail) => {
            tracing::error!(%detail, "{refusal}");
            let error = build_error_response(
                ExceptionCode::ServerException,
                refusal,
                ErrorField::Message,
                None,
                None,
                None,
            );
            (
                StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                Json(Value::Object(error.body)),
            )
                .into_response()
        }
    }
}
