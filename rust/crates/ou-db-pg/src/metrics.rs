//! PostgreSQL client self-metrics (`db.client.operation.*`, `db.client.error.count`,
//! `db.client.lock_contention.count`, `db.client.timeout.count`, and the `pending` waiter
//! count for `db.client.connection.count`, #14608).
//!
//! `sqlx 0.9` reports a pool's `size()` and `num_idle()`, but not how many callers are waiting
//! for a connection (`pending`). [`PgPoolWaiters`] tracks callers blocked in `pool.acquire()`
//! when the pool is at capacity so `db.client.connection.count{state="pending"}` and
//! `OneUptimeDatabaseConnectionsWaiting` report real wait queues.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ou_runtime::app_metrics::database::{self, DbPoolRole, DbSystem, PostgresPoolSnapshot};
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres, Transaction};

/// Tracks queries currently waiting to acquire a connection from one PostgreSQL pool.
#[derive(Debug, Default, Clone)]
pub struct PgPoolWaiters {
    waiting: Arc<AtomicUsize>,
}

struct WaiterGuard<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

impl PgPoolWaiters {
    /// Creates a fresh waiter counter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of callers currently blocked waiting for a connection.
    pub fn count(&self) -> u64 {
        u64::try_from(self.waiting.load(Ordering::Acquire)).unwrap_or(0)
    }

    /// Counts a caller as waiting when `pool` has no connection to lend and opens no more.
    fn wait_for(&self, pool: &PgPool) -> Option<WaiterGuard<'_>> {
        let is_full = pool.size() >= pool.options().get_max_connections();
        (is_full && pool.num_idle() == 0).then(|| {
            self.waiting.fetch_add(1, Ordering::AcqRel);
            WaiterGuard {
                counter: &self.waiting,
            }
        })
    }

    /// Acquires a connection from `pool`, incrementing `pending` while blocked if the pool is
    /// already at capacity, and recording `acquire_timeout` / pool errors if acquire fails.
    ///
    /// Always through `acquire`: `try_acquire` lends a connection without the pool's test, also
    /// one that PostgreSQL closed or stopped answering on while it was idle.
    pub async fn acquire(
        &self,
        pool: &PgPool,
        role: DbPoolRole,
    ) -> Result<PoolConnection<Postgres>, sqlx::Error> {
        let _guard = self.wait_for(pool);
        let acquired = pool.acquire().await;
        if let Err(ref err) = acquired {
            record_pool_acquire_error(role, err);
        }
        acquired
    }

    /// Begins a transaction on `pool`, incrementing `pending` while blocked if the pool is
    /// already at capacity, and recording `acquire_timeout` / pool errors if begin fails.
    pub async fn begin<'c>(
        &self,
        pool: &PgPool,
        role: DbPoolRole,
    ) -> Result<Transaction<'c, Postgres>, sqlx::Error> {
        let _guard = self.wait_for(pool);
        let tx = pool.begin().await;
        if let Err(ref err) = tx {
            record_pool_acquire_error(role, err);
        }
        tx
    }

    /// Reads the current `used`, `idle`, and `pending` connection counts of `pool`.
    pub fn snapshot(&self, pool: &PgPool, role: DbPoolRole) -> PostgresPoolSnapshot {
        let total = u64::from(pool.size());
        let idle = u64::try_from(pool.num_idle()).unwrap_or(0);
        let used = total.saturating_sub(idle);
        PostgresPoolSnapshot {
            role,
            used,
            idle,
            pending: self.count(),
        }
    }
}

fn record_pool_acquire_error(role: DbPoolRole, err: &sqlx::Error) {
    let err_type = describe_sqlx_error(err);
    database::record_error(DbSystem::Postgres, "POOL", role, &err_type);
    if matches!(err, sqlx::Error::PoolTimedOut) {
        database::record_timeout(DbSystem::Postgres, "acquire_timeout");
    }
}

/// Bounded `error.type` label for a `sqlx::Error`, matching Node's `describeDatabaseError`:
/// 5-character SQLSTATE when PostgreSQL answered with one, else the error variant name.
pub fn describe_sqlx_error(err: &sqlx::Error) -> String {
    if let Some(code) = err.as_database_error().and_then(|db| db.code()) {
        if code.len() == 5 {
            return code.into_owned();
        }
    }
    match err {
        sqlx::Error::PoolTimedOut => "PoolTimedOut".to_string(),
        sqlx::Error::PoolClosed => "PoolClosed".to_string(),
        sqlx::Error::Io(_) => "IoError".to_string(),
        sqlx::Error::Tls(_) => "TlsError".to_string(),
        sqlx::Error::Protocol(_) => "ProtocolError".to_string(),
        sqlx::Error::RowNotFound => "RowNotFound".to_string(),
        sqlx::Error::ColumnDecode { .. } => "ColumnDecode".to_string(),
        sqlx::Error::WorkerCrashed => "WorkerCrashed".to_string(),
        sqlx::Error::Database(_) => "DatabaseError".to_string(),
        _ => "Error".to_string(),
    }
}

/// Records `db.client.operation.count`, `db.client.operation.duration`, and on error
/// `db.client.error.count`, `db.client.lock_contention.count` (`55P03` / `40P01`), and
/// `db.client.timeout.count` (`57014` -> `query_timeout`, `PoolTimedOut` -> `acquire_timeout`).
pub fn record_pg_query_result<T>(
    operation: &str,
    role: DbPoolRole,
    duration: Duration,
    result: &Result<T, sqlx::Error>,
) {
    database::record_operation(
        DbSystem::Postgres,
        operation,
        role,
        result.is_ok(),
        duration,
    );
    if let Err(err) = result {
        let err_type = describe_sqlx_error(err);
        database::record_error(DbSystem::Postgres, operation, role, &err_type);
        if let Some(code) = err.as_database_error().and_then(|db| db.code()) {
            match code.as_ref() {
                "55P03" | "40P01" => database::record_lock_contention(code.as_ref()),
                "57014" => database::record_timeout(DbSystem::Postgres, "query_timeout"),
                _ => {}
            }
        } else if matches!(err, sqlx::Error::PoolTimedOut) {
            database::record_timeout(DbSystem::Postgres, "acquire_timeout");
        } else if crate::query_timeout::is_query_read_timeout(err) {
            database::record_timeout(DbSystem::Postgres, "query_timeout");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_testkit::TestPgDatabase;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use tokio::sync::oneshot;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn pg_pool_waiters_tracks_pending_connection_and_acquire_timeout_on_live_postgres(
    ) -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_millis(250))
            .connect(db.url())
            .await?;

        let waiters = PgPoolWaiters::new();
        // Hold the single connection in the pool.
        let held = waiters.acquire(&pool, DbPoolRole::Primary).await?;
        let snap_full = waiters.snapshot(&pool, DbPoolRole::Primary);
        assert_eq!(snap_full.used, 1);
        assert_eq!(snap_full.idle, 0);
        assert_eq!(snap_full.pending, 0);

        // Start a second caller that must wait for the held connection.
        let waiters_bg = waiters.clone();
        let pool_bg = pool.clone();
        let (entered_tx, entered_rx) = oneshot::channel();
        let waiter_task = tokio::spawn(async move {
            let _ = entered_tx.send(());
            waiters_bg.acquire(&pool_bg, DbPoolRole::Primary).await
        });
        let _ = entered_rx.await;

        // Observe pending == 1 while the second caller is blocked.
        let mut saw_pending = false;
        for _ in 0..40 {
            if waiters.count() == 1 {
                saw_pending = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(saw_pending, "expected pending waiter count to reach 1");

        // Release held connection -> waiter succeeds and pending returns to 0.
        drop(held);
        let conn2 = waiter_task.await??;
        assert_eq!(waiters.count(), 0);

        // Now hold conn2 past acquire_timeout -> acquire_timeout metric increments.
        let timeout_before = database::TIMEOUT_COUNT.sum_of(&[
            ("db.system.name", "postgresql"),
            ("reason", "acquire_timeout"),
        ]);
        let timed_out = waiters.acquire(&pool, DbPoolRole::Primary).await;
        assert!(matches!(timed_out, Err(sqlx::Error::PoolTimedOut)));
        assert_eq!(waiters.count(), 0);
        assert_eq!(
            database::TIMEOUT_COUNT.sum_of(&[
                ("db.system.name", "postgresql"),
                ("reason", "acquire_timeout")
            ]) - timeout_before,
            1.0
        );
        drop(conn2);

        // Trigger a real PostgreSQL statement_timeout (57014) and lock_not_available (55P03).
        let base_opts: PgConnectOptions = db.url().parse()?;
        let timed_pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(base_opts.options([("statement_timeout", "100"), ("lock_timeout", "50")]))
            .await?;
        let q_timeout_before = database::TIMEOUT_COUNT.sum_of(&[
            ("db.system.name", "postgresql"),
            ("reason", "query_timeout"),
        ]);
        let started = std::time::Instant::now();
        let res = sqlx::query("SELECT pg_sleep(1)").execute(&timed_pool).await;
        record_pg_query_result("SELECT", DbPoolRole::Primary, started.elapsed(), &res);
        assert!(res.is_err());
        assert_eq!(
            database::TIMEOUT_COUNT.sum_of(&[
                ("db.system.name", "postgresql"),
                ("reason", "query_timeout")
            ]) - q_timeout_before,
            1.0
        );

        // Trigger real 55P03 lock_not_available via SELECT ... FOR UPDATE NOWAIT.
        sqlx::query("CREATE TABLE lock_test (id int primary key)")
            .execute(&timed_pool)
            .await?;
        sqlx::query("INSERT INTO lock_test VALUES (1)")
            .execute(&timed_pool)
            .await?;
        let mut tx = timed_pool.begin().await?;
        sqlx::query("SELECT id FROM lock_test WHERE id = 1 FOR UPDATE")
            .execute(&mut *tx)
            .await?;
        let lock_before = database::LOCK_CONTENTION_COUNT.sum_of(&[
            ("db.system.name", "postgresql"),
            ("db.response.status_code", "55P03"),
        ]);
        let started = std::time::Instant::now();
        let contended = sqlx::query("SELECT id FROM lock_test WHERE id = 1 FOR UPDATE NOWAIT")
            .execute(&timed_pool)
            .await;
        record_pg_query_result("SELECT", DbPoolRole::Primary, started.elapsed(), &contended);
        assert!(contended.is_err());
        assert_eq!(
            database::LOCK_CONTENTION_COUNT.sum_of(&[
                ("db.system.name", "postgresql"),
                ("db.response.status_code", "55P03"),
            ]) - lock_before,
            1.0
        );
        tx.rollback().await?;
        Ok(())
    }
}
