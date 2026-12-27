//! What Node's StatusAPI says of the datastores.
//!
//! `/status/ready` is ready once the boot has finished and PostgreSQL
//! answers; the runtime's probe asks [`Health::ready_check`], which reads
//! what [`Health::watch`] last found. Node's `readyCheck` asked Valkey too,
//! without which it could do nothing. This server goes on without it, and
//! Kubernetes sends no request to a pod that is not ready: every pod would
//! have been left out at once. What it goes on without, Valkey or ClickHouse,
//! the answer names ([`Health::goes_on_without`]). While the start applies migrations or waits for
//! them, it names those ([`not_ready_answer`]). `/status/database`, `/status/global-cache`
//! and `/status/analytics-database` (and their `/api/` twins) ask the
//! datastore itself, each at most once in [`CHECK_KEPT_FOR`] however many want to know,
//! as Node's do.
//!
//! These addresses are open to anybody, so they say which datastore is away, and
//! `/status/ready` which kind of failure it is. What the datastore's client said,
//! with its names and settings, is in the log.

use ou_runtime::faults::caught;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use ou_admin::health_catalogue::catalogue;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_ch::ClickHouseClient;
use ou_runtime::app_metrics::health::{record_dependency_check, Dependency};
use ou_runtime::{GoesOnWithoutFn, HealthCheckFn};
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode};
use serde_json::{json, Value};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::sync::{watch, Mutex};
use tokio::time::Instant;

use crate::boot::Boot;
use crate::datastore_wait::DatastoreFailure;
use crate::datastores::{describe_postgres_tls_error_with_info, Datastores, PostgresTlsInfo};

mod starting;

pub use starting::not_ready_answer;

/// How long one datastore check may take.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// How long what a datastore's check found is the answer, before the datastore is asked again.
const CHECK_KEPT_FOR: Duration = Duration::from_secs(5);

/// How long a connection beside the pool may take to say why the pool gets none.
const OWN_CONNECTION_TIMEOUT: Duration = Duration::from_millis(2_500);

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
    kept: Arc<KeptChecks>,
}

/// What the last checks found.
#[derive(Debug)]
struct Board {
    /// `None` when PostgreSQL answered, else what went wrong, in words that anybody may read.
    postgres: watch::Sender<Option<&'static str>>,
    /// Whether ClickHouse did not answer.
    is_clickhouse_away: AtomicBool,
}

/// What the checks behind `/status/database` and its like last found.
#[derive(Debug, Default)]
struct KeptChecks {
    database: KeptCheck,
    global_cache: KeptCheck,
    analytics_database: KeptCheck,
}

/// When one datastore's check last ended, and whether the datastore answered. Held while a check
/// runs, so whoever asks meanwhile gets what that one finds.
#[derive(Debug, Default)]
struct KeptCheck(Mutex<Option<(Instant, bool)>>);

impl KeptCheck {
    /// Whether the datastore answers: what the last check found, or `check` now when that is
    /// [`CHECK_KEPT_FOR`] ago. The log says why it does not, after `refusal`.
    async fn answers(
        &self,
        refusal: &str,
        check: impl std::future::Future<Output = Result<(), String>>,
    ) -> bool {
        let mut last = self.0.lock().await;
        if let Some((_, answered)) = last.filter(|(at, _)| at.elapsed() < CHECK_KEPT_FOR) {
            return answered;
        }
        let found = check.await;
        if let Err(detail) = &found {
            tracing::error!(%detail, "{refusal}");
        }
        *last = Some((Instant::now(), found.is_ok()));
        found.is_ok()
    }
}

impl Health {
    /// Checks for `datastores`; until the first one runs, PostgreSQL counts
    /// as not answering.
    pub fn new(datastores: &Datastores) -> Self {
        Self {
            postgres: datastores.postgres.clone(),
            postgres_tls: datastores.postgres_tls.clone(),
            clickhouse: datastores.clickhouse.clone(),
            cache: datastores.cache.clone(),
            board: Arc::new(Board {
                postgres: watch::Sender::new(Some("not checked yet")),
                is_clickhouse_away: AtomicBool::new(false),
            }),
            kept: Arc::default(),
        }
    }

    /// Checks PostgreSQL and ClickHouse now and every `interval` after, for
    /// [`Health::ready_check`] and [`Health::goes_on_without`]. Neither waits for the other.
    pub fn watch(&self, interval: Duration) {
        let health = self.clone();
        tokio::spawn(async move {
            loop {
                // A check that panics is logged, and the next one looks again.
                let _ = caught(health.check_now()).await;
                tokio::time::sleep(interval).await;
            }
        });
        let health = self.clone();
        tokio::spawn(async move {
            loop {
                let _ = caught(health.check_clickhouse_now()).await;
                tokio::time::sleep(interval).await;
            }
        });
    }

    /// Checks PostgreSQL once, and keeps in short what went wrong. The log says it whole as it
    /// begins, and again when it becomes another failure.
    pub async fn check_now(&self) {
        let away = ask_postgres(&self.postgres, &self.postgres_tls).await.err();
        let found = away.as_ref().map(|away| away.in_short);
        let before = self.board.postgres.send_replace(found);
        if let Some(PostgresAway { in_short, detail }) = away.filter(|_| found != before) {
            tracing::error!(%detail, "PostgreSQL is not ready: {in_short}");
        }
    }

    /// Checks ClickHouse once, and keeps whether it answered.
    pub async fn check_clickhouse_now(&self) {
        let is_away = check_clickhouse(&self.clickhouse).await.is_err();
        let kept = &self.board.is_clickhouse_away;
        kept.store(is_away, Ordering::Relaxed);
    }

    /// What this server goes on without: what OneUptime Health says of Valkey while it is away,
    /// and of ClickHouse while it is, or while its tables are not this release's yet.
    pub fn goes_on_without(&self) -> GoesOnWithoutFn {
        let health = self.clone();
        Arc::new(move || {
            let clickhouse = health.board.is_clickhouse_away.load(Ordering::Relaxed)
                || health.clickhouse.tables().why_missing().is_some();
            let valkey = health.cache.as_ref().is_some_and(|valkey| valkey.is_away());
            [("clickhouse", clickhouse), ("valkey", valkey)]
                .into_iter()
                .filter(|(_, is_away)| *is_away)
                .filter_map(|(finding, _)| catalogue().finding(finding))
                .map(|finding| finding.words.clone())
                .collect()
        })
    }

    /// `/status/ready`'s check: the boot has finished, and the last check
    /// found PostgreSQL answering.
    pub fn ready_check(&self, boot: &Boot) -> HealthCheckFn {
        let board = Arc::clone(&self.board);
        let boot = boot.clone();
        Arc::new(move || {
            if let Some(waiting_for) = boot.waiting_for() {
                return Err(format!("The server is starting: {waiting_for}."));
            }
            if let Some(in_short) = *board.postgres.borrow() {
                return Err(format!("PostgreSQL is not ready: {in_short}"));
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

/// Asks PostgreSQL for `SELECT 1`: what its client said when it does not answer, or, of a
/// certificate that was refused, how to put that right (`#14274`). For the log.
pub async fn check_postgres_with_tls(pool: &PgPool, tls: &PostgresTlsInfo) -> Result<(), String> {
    ask_postgres(pool, tls).await.map_err(|away| away.detail)
}

/// Why PostgreSQL did not answer a check.
struct PostgresAway {
    /// What went wrong, in words that anybody may read.
    in_short: &'static str,
    /// What its client said, or how to put a refused certificate right: for the log.
    detail: String,
}

/// Asks PostgreSQL for `SELECT 1`. A pool tries a connection that is refused again and again
/// until its time is over, and says only that: so then a connection of the check's own says why.
async fn ask_postgres(pool: &PgPool, tls: &PostgresTlsInfo) -> Result<(), PostgresAway> {
    let asked = sqlx::query("SELECT 1").execute(pool);
    let error = match tokio::time::timeout(CHECK_TIMEOUT, asked).await {
        Ok(Ok(_)) => return Ok(()),
        Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => {
            let own = connect_beside(pool).await;
            own.err().unwrap_or(sqlx::Error::PoolTimedOut)
        }
        Ok(Err(error)) => error,
    };
    let explained = describe_postgres_tls_error_with_info(&error, tls);
    Err(PostgresAway {
        in_short: DatastoreFailure::of_postgres(&error).in_short,
        detail: explained.unwrap_or_else(|| error.to_string()),
    })
}

/// Opens a connection as `pool` does, beside it, and closes it again.
async fn connect_beside(pool: &PgPool) -> Result<(), sqlx::Error> {
    let options = pool.connect_options();
    let own = async { PgConnection::connect_with(&options).await?.close().await };
    tokio::time::timeout(OWN_CONNECTION_TIMEOUT, own)
        .await
        .unwrap_or(Err(sqlx::Error::PoolTimedOut))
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
        &health.kept.database,
        check_postgres_with_tls(&health.postgres, &health.postgres_tls),
        "Database is not connected",
    )
    .await
}

async fn global_cache_status(
    axum::extract::State(health): axum::extract::State<Health>,
) -> Response {
    answer(
        Dependency::GlobalCache,
        &health.kept.global_cache,
        check_cache(health.cache.as_deref()),
        "Global cache is not connected",
    )
    .await
}

async fn analytics_database_status(
    axum::extract::State(health): axum::extract::State<Health>,
) -> Response {
    answer(
        Dependency::AnalyticsDatabase,
        &health.kept.analytics_database,
        check_clickhouse(&health.clickhouse),
        "Analytics database is not connected",
    )
    .await
}

/// `{"status": "ok"}`, or Node's error answer naming the datastore (the
/// detail goes to the log: the route is open to anyone), each counted in
/// `status.dependency.check.count` by `dependency` and outcome.
async fn answer(
    dependency: Dependency,
    kept: &KeptCheck,
    check: impl std::future::Future<Output = Result<(), String>>,
    refusal: &str,
) -> Response {
    let answered = kept.answers(refusal, check).await;
    record_dependency_check(dependency, answered);
    if answered {
        return (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response();
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const REFUSAL: &str = "Database is not connected";

    #[tokio::test(start_paused = true)]
    async fn a_datastore_is_asked_at_most_once_in_five_seconds() {
        let (kept, asked) = (KeptCheck::default(), AtomicUsize::new(0));
        let ask = |found: Result<(), &str>| {
            let found = found.map_err(str::to_string);
            let check = async {
                asked.fetch_add(1, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_secs(1)).await;
                found
            };
            kept.answers(REFUSAL, check)
        };
        // Whoever asks while the check runs gets what it finds.
        let at_once = futures::future::join_all((0..20).map(|_| ask(Ok(())))).await;
        assert_eq!(at_once, [true; 20]);
        assert_eq!(asked.load(Ordering::Relaxed), 1);

        // What a check found, good or bad, holds for five seconds from its end.
        let almost = CHECK_KEPT_FOR - Duration::from_millis(1);
        for (now, before, checks) in [
            (Err("connection refused"), true, 2),
            (Ok(()), false, 3),
            (Ok(()), true, 4),
        ] {
            tokio::time::advance(almost).await;
            assert_eq!(ask(now).await, before);
            assert_eq!(asked.load(Ordering::Relaxed), checks - 1);
            tokio::time::advance(Duration::from_millis(1)).await;
            assert_eq!(ask(now).await, now.is_ok());
            assert_eq!(asked.load(Ordering::Relaxed), checks);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_check_whose_caller_hangs_up_is_asked_again_for_the_next() {
        let kept = KeptCheck::default();
        let given_up = tokio::time::timeout(
            Duration::from_secs(1),
            kept.answers(REFUSAL, std::future::pending()),
        );
        assert!(given_up.await.is_err());
        assert!(kept.answers(REFUSAL, async { Ok(()) }).await);
    }
}
