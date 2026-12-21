//! Client-side PostgreSQL statement timeout with server-side backend cancellation
//! (Node's `CancelOnTimeoutClient.ts`, `#15434`).
//!
//! PostgreSQL's `statement_timeout` (`DATABASE_STATEMENT_TIMEOUT_MS`, 30 s default)
//! is requested at connect, but behind a pooler that drops startup parameters
//! (PgBouncer in transaction mode, managed pooled endpoints) with no timeout on the
//! role — or on a connection that went silent — nothing bounds a statement on the
//! server side.
//!
//! [`CancelOnTimeoutPool`] enforces `DATABASE_QUERY_TIMEOUT_MS` (default
//! `statement_timeout_ms + 5000` = 35 s; `0` disables client-side timeouts) on the
//! app's side:
//!
//! 1. Each connection's `pg_backend_pid()` is asked once when checked out fresh and
//!    remembered while that connection is reused from a small bounded idle cache
//!    (which drains immediately on `PgPool::close()` via `close_event()` so closing
//!    a pool never hangs).
//! 2. Each statement runs under `tokio::time::timeout(query_timeout, ...)`.
//! 3. When a statement outruns its deadline:
//!    - PostgreSQL is sent `SELECT pg_cancel_backend($1)` on a second connection;
//!    - the caller waits up to [`CANCEL_ANSWER_WAIT`] (5 s) for the database's answer
//!      (normally SQLSTATE `57014`, or the finished result if it settled just before
//!      the cancel arrived);
//!    - if no answer arrives within [`CANCEL_ANSWER_WAIT`], the caller receives an
//!      `io::ErrorKind::TimedOut` error with [`QUERY_READ_TIMEOUT_MESSAGE`]
//!      (`"Query read timeout"`);
//!    - either way, the timed-out connection is marked `close_on_drop()` and closed
//!      rather than returned to the pool, so PostgreSQL automatically rolls back any
//!      open transaction and no later request ever inherits a wedged or dirty session.

use crate::metrics::PgPoolWaiters;
use ou_runtime::app_metrics::database::DbPoolRole;
use parking_lot::Mutex;
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, PgPool, Postgres};
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a caller waits for PostgreSQL's answer once its statement is being
/// cancelled (`CANCEL_ANSWER_WAIT_IN_MS`).
pub const CANCEL_ANSWER_WAIT_MS: u64 = 5_000;

/// [`CANCEL_ANSWER_WAIT_MS`] as a [`Duration`].
pub const CANCEL_ANSWER_WAIT: Duration = Duration::from_millis(CANCEL_ANSWER_WAIT_MS);

/// Error text returned when a timed-out statement receives no answer after
/// [`CANCEL_ANSWER_WAIT`] (`QUERY_READ_TIMEOUT_MESSAGE`).
pub const QUERY_READ_TIMEOUT_MESSAGE: &str = "Query read timeout";

/// Maximum duration a connection stays in the local PID-cached idle queue before
/// the background reaper releases it back to `sqlx::PgPool` so the pool's own
/// idle/lifetime policies and other pool callers are never starved.
const LOCAL_IDLE_HOLD_MAX: Duration = Duration::from_secs(2);

/// How often the active reaper checks locally cached idle connections for expiry
/// or `PgPool` pressure while any wrapper holds an idle connection.
const LOCAL_IDLE_REAPER_POLL: Duration = Duration::from_millis(100);

/// Upper bound on how many PID-cached connections may be held locally across
/// wrappers sharing the same `PgPool`.
const MAX_LOCAL_IDLE_CONNECTIONS: usize = 8;

/// Process-wide client-side query timeout in milliseconds (`0` = disabled/unset).
static PROCESS_QUERY_TIMEOUT_MS: AtomicU64 = AtomicU64::new(0);

/// Boxed future borrowing a [`PgConnection`] for one statement or operation.
pub type PgConnFuture<'c, T> = Pin<Box<dyn Future<Output = Result<T, sqlx::Error>> + Send + 'c>>;

/// Sets the process-wide client-side PostgreSQL query timeout (`DATABASE_QUERY_TIMEOUT_MS`).
/// Passing `None` (or `Some(Duration::ZERO)`) disables client-side timeouts.
pub fn set_default_query_timeout(timeout: Option<Duration>) {
    let ms = timeout
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    PROCESS_QUERY_TIMEOUT_MS.store(ms, Ordering::Relaxed);
}

/// Returns the process-wide client-side PostgreSQL query timeout, if enabled.
pub fn default_query_timeout() -> Option<Duration> {
    match PROCESS_QUERY_TIMEOUT_MS.load(Ordering::Relaxed) {
        0 => None,
        ms => Some(Duration::from_millis(ms)),
    }
}

/// The longest a caller waits for one statement: `query_timeout_ms` plus
/// [`CANCEL_ANSWER_WAIT_MS`], or `0` when client-side timeouts are disabled
/// (`getLongestStatementWaitInMs`).
pub fn longest_statement_wait_ms(query_timeout_ms: u64) -> u64 {
    if query_timeout_ms == 0 {
        0
    } else {
        query_timeout_ms.saturating_add(CANCEL_ANSWER_WAIT_MS)
    }
}

/// Returns `true` when `error` is a client-side `Query read timeout` raised by
/// [`CancelOnTimeoutPool`] after PostgreSQL failed to answer a cancel request.
pub fn is_query_read_timeout(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Io(io) => {
            io.kind() == std::io::ErrorKind::TimedOut
                && io.to_string().contains(QUERY_READ_TIMEOUT_MESSAGE)
        }
        _ => false,
    }
}

/// Builds the canonical `Query read timeout` [`sqlx::Error`].
fn query_read_timeout_error() -> sqlx::Error {
    sqlx::Error::Io(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        QUERY_READ_TIMEOUT_MESSAGE,
    ))
}

/// Whether `error` leaves the underlying connection healthy enough to reuse.
fn is_connection_reusable<T>(result: &Result<T, sqlx::Error>) -> bool {
    match result {
        Ok(_) => true,
        Err(sqlx::Error::Database(_))
        | Err(sqlx::Error::RowNotFound)
        | Err(sqlx::Error::ColumnIndexOutOfBounds { .. })
        | Err(sqlx::Error::ColumnNotFound(_))
        | Err(sqlx::Error::ColumnDecode { .. })
        | Err(sqlx::Error::Decode(_))
        | Err(sqlx::Error::TypeNotFound { .. }) => true,
        Err(_) => false,
    }
}

/// A pooled PostgreSQL connection paired with its `pg_backend_pid()`, asked once
/// when checked out from `PgPool`.
pub struct CheckedConnection {
    conn: PoolConnection<Postgres>,
    backend_pid: i32,
    acquired_at: Instant,
    last_used_at: Instant,
}

impl CheckedConnection {
    /// Returns the PostgreSQL backend process ID cached for this connection.
    pub fn backend_pid(&self) -> i32 {
        self.backend_pid
    }

    /// Borrows the underlying [`PgConnection`].
    pub fn connection_mut(&mut self) -> &mut PgConnection {
        &mut self.conn
    }

    /// Marks the connection to close on drop and drops it without returning it to
    /// the pool.
    pub fn close_and_drop(mut self) {
        self.conn.close_on_drop();
        drop(self.conn);
    }

    /// Gracefully closes the connection (bounded by 2 s) so its backend terminates
    /// immediately and its pool slot is freed for a fresh connection.
    pub async fn close_now(mut self) {
        self.conn.close_on_drop();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.conn.close()).await;
    }
}

impl fmt::Debug for CheckedConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckedConnection")
            .field("backend_pid", &self.backend_pid)
            .finish_non_exhaustive()
    }
}

/// Wrapper over a [`PgPool`] that enforces `DATABASE_QUERY_TIMEOUT_MS` per statement,
/// cancels runaway statements via `pg_cancel_backend($1)` from a second connection,
/// waits up to [`CANCEL_ANSWER_WAIT`] for PostgreSQL's answer, and closes any
/// timed-out connection instead of returning it to the pool.
#[derive(Clone)]
pub struct CancelOnTimeoutPool {
    pool: PgPool,
    /// `Some(explicit)` overrides process default (`Some(None)` explicitly disables);
    /// `None` reads [`default_query_timeout`] dynamically.
    explicit_query_timeout: Option<Option<Duration>>,
    cancel_answer_wait: Duration,
    idle: Arc<Mutex<VecDeque<CheckedConnection>>>,
    reaper_running: Arc<AtomicBool>,
    pid_lookups: Arc<AtomicU64>,
    waiters: PgPoolWaiters,
    role: DbPoolRole,
}

impl fmt::Debug for CancelOnTimeoutPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancelOnTimeoutPool")
            .field("query_timeout", &self.effective_query_timeout())
            .field("cancel_answer_wait", &self.cancel_answer_wait)
            .finish_non_exhaustive()
    }
}

impl CancelOnTimeoutPool {
    /// Creates a wrapper with an explicit per-statement client timeout (`None` disables).
    pub fn new(pool: PgPool, query_timeout: Option<Duration>) -> Self {
        let normalized = query_timeout.filter(|d| !d.is_zero());
        Self {
            pool,
            explicit_query_timeout: Some(normalized),
            cancel_answer_wait: CANCEL_ANSWER_WAIT,
            idle: Arc::new(Mutex::new(VecDeque::new())),
            reaper_running: Arc::new(AtomicBool::new(false)),
            pid_lookups: Arc::new(AtomicU64::new(0)),
            waiters: PgPoolWaiters::new(),
            role: DbPoolRole::Primary,
        }
    }

    /// Creates a wrapper that follows the process-wide [`default_query_timeout`] set
    /// from `DATABASE_QUERY_TIMEOUT_MS` during datastore startup.
    pub fn from_process_default(pool: PgPool) -> Self {
        Self {
            pool,
            explicit_query_timeout: None,
            cancel_answer_wait: CANCEL_ANSWER_WAIT,
            idle: Arc::new(Mutex::new(VecDeque::new())),
            reaper_running: Arc::new(AtomicBool::new(false)),
            pid_lookups: Arc::new(AtomicU64::new(0)),
            waiters: PgPoolWaiters::new(),
            role: DbPoolRole::Primary,
        }
    }

    /// Shares `waiters` with the pool gauge observer for `role` so
    /// `db.client.connection.count{state="pending"}` reflects blocked acquires.
    pub fn with_waiters(mut self, waiters: PgPoolWaiters, role: DbPoolRole) -> Self {
        self.waiters = waiters;
        self.role = role;
        self
    }

    /// Overrides the per-statement query timeout on this wrapper (`None` disables).
    pub fn with_query_timeout(mut self, query_timeout: Option<Duration>) -> Self {
        self.explicit_query_timeout = Some(query_timeout.filter(|d| !d.is_zero()));
        self
    }

    /// Overrides how long the wrapper waits for PostgreSQL's answer after sending
    /// `pg_cancel_backend` (defaults to [`CANCEL_ANSWER_WAIT`] = 5 s).
    pub fn with_cancel_answer_wait(mut self, wait: Duration) -> Self {
        self.cancel_answer_wait = wait;
        self
    }

    /// Returns the underlying [`PgPool`].
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Returns the active client-side timeout, if any.
    pub fn effective_query_timeout(&self) -> Option<Duration> {
        match self.explicit_query_timeout {
            Some(explicit) => explicit,
            None => default_query_timeout(),
        }
    }

    /// Number of `SELECT pg_backend_pid()` lookups performed on fresh connections.
    pub fn pid_lookups(&self) -> u64 {
        self.pid_lookups.load(Ordering::Relaxed)
    }

    /// Releases all locally PID-cached idle connections back to `PgPool`.
    pub fn clear_idle(&self) {
        let drained: Vec<CheckedConnection> = {
            let mut guard = self.idle.lock();
            guard.drain(..).collect()
        };
        drop(drained);
    }

    fn max_local_idle(&self) -> usize {
        let max_conns = self.pool.options().get_max_connections() as usize;
        if max_conns < 2 {
            0
        } else {
            ((max_conns - 1) / 2).clamp(1, MAX_LOCAL_IDLE_CONNECTIONS)
        }
    }

    /// Connections currently checked out of `self.pool` across every caller and
    /// every `CancelOnTimeoutPool` wrapper sharing it.
    fn pool_checked_out(&self) -> usize {
        (self.pool.size() as usize).saturating_sub(self.pool.num_idle())
    }

    fn local_idle_ttl(&self) -> Duration {
        self.pool
            .options()
            .get_idle_timeout()
            .map_or(LOCAL_IDLE_HOLD_MAX, |pool_idle| {
                pool_idle.min(LOCAL_IDLE_HOLD_MAX)
            })
    }

    /// Starts a lightweight reaper task while `self.idle` holds any connections.
    /// The reaper releases connections immediately on `PgPool::close()`, under
    /// pool pressure (when every slot in `PgPool` is checked out), or once a
    /// connection has sat idle past `local_idle_ttl()` / `max_lifetime`, and
    /// exits as soon as `self.idle` is empty (so short-lived wrappers never leak
    /// background tasks).
    fn ensure_reaper_running(&self) {
        if self
            .reaper_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.reaper_running.store(false, Ordering::Release);
            return;
        };
        let weak_idle = Arc::downgrade(&self.idle);
        let reaper_running = Arc::clone(&self.reaper_running);
        let pool = self.pool.clone();
        let idle_ttl = self.local_idle_ttl();
        let max_lifetime = self.pool.options().get_max_lifetime();
        let max_conns = self.pool.options().get_max_connections() as usize;
        handle.spawn(async move {
            let mut close_event = std::pin::pin!(pool.close_event());
            loop {
                tokio::select! {
                    () = &mut close_event => {
                        if let Some(idle) = weak_idle.upgrade() {
                            let drained: Vec<CheckedConnection> = {
                                let mut guard = idle.lock();
                                let items = guard.drain(..).collect();
                                reaper_running.store(false, Ordering::Release);
                                items
                            };
                            drop(drained);
                        } else {
                            reaper_running.store(false, Ordering::Release);
                        }
                        return;
                    }
                    () = tokio::time::sleep(LOCAL_IDLE_REAPER_POLL) => {}
                }
                let Some(idle) = weak_idle.upgrade() else {
                    reaper_running.store(false, Ordering::Release);
                    return;
                };
                let now = Instant::now();
                let under_pressure =
                    pool.is_closed() || (pool.size() as usize >= max_conns && pool.num_idle() == 0);
                let (evicted, should_exit) = {
                    let mut guard = idle.lock();
                    let mut evicted = Vec::new();
                    if under_pressure {
                        evicted.extend(guard.drain(..));
                    } else {
                        let mut kept = VecDeque::with_capacity(guard.len());
                        while let Some(entry) = guard.pop_front() {
                            let idle_ok =
                                now.saturating_duration_since(entry.last_used_at) <= idle_ttl;
                            let age_ok = max_lifetime.is_none_or(|max| {
                                now.saturating_duration_since(entry.acquired_at) < max
                            });
                            if idle_ok && age_ok {
                                kept.push_back(entry);
                            } else {
                                evicted.push(entry);
                            }
                        }
                        *guard = kept;
                    }
                    let empty = guard.is_empty();
                    if empty {
                        reaper_running.store(false, Ordering::Release);
                    }
                    (evicted, empty)
                };
                drop(evicted);
                if should_exit {
                    return;
                }
            }
        });
    }

    fn pop_fresh_idle(&self) -> Option<CheckedConnection> {
        let now = Instant::now();
        let idle_ttl = self.local_idle_ttl();
        let max_lifetime = self.pool.options().get_max_lifetime();
        let mut stale = Vec::new();
        let mut found = None;
        {
            let mut guard = self.idle.lock();
            while let Some(entry) = guard.pop_back() {
                let idle_ok = now.saturating_duration_since(entry.last_used_at) <= idle_ttl;
                let age_ok = max_lifetime
                    .is_none_or(|max| now.saturating_duration_since(entry.acquired_at) < max);
                if idle_ok && age_ok && !self.pool.is_closed() {
                    found = Some(entry);
                    break;
                }
                stale.push(entry);
            }
        }
        drop(stale);
        found
    }

    /// Checks out a connection with its `pg_backend_pid()` already known, asking
    /// PostgreSQL once for newly acquired connections.
    pub async fn checkout(&self) -> Result<CheckedConnection, sqlx::Error> {
        if let Some(cached) = self.pop_fresh_idle() {
            return Ok(cached);
        }
        let mut conn = self.waiters.acquire(&self.pool, self.role).await?;
        let pid_query =
            sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()").fetch_one(&mut *conn);
        let backend_pid = match self.effective_query_timeout() {
            Some(limit) => match tokio::time::timeout(limit, pid_query).await {
                Ok(Ok(pid)) => pid,
                Ok(Err(err)) => {
                    conn.close_on_drop();
                    return Err(err);
                }
                Err(_) => {
                    conn.close_on_drop();
                    return Err(query_read_timeout_error());
                }
            },
            None => pid_query.await?,
        };
        self.pid_lookups.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        Ok(CheckedConnection {
            conn,
            backend_pid,
            acquired_at: now,
            last_used_at: now,
        })
    }

    /// Returns a healthy, non-timed-out connection to the bounded local PID cache
    /// (or releases it directly back to `PgPool` when the pool-wide checked-out
    /// budget is full, the local cache is full, or the pool is closing).
    pub fn checkin(&self, mut checked: CheckedConnection) {
        let cap = self.max_local_idle();
        // `checked` is still checked out of `self.pool` right now, so
        // `pool_checked_out()` includes it as well as every active query and
        // every connection cached by other `CancelOnTimeoutPool` wrappers
        // sharing this `PgPool`. Capping here guarantees that many wrappers
        // sharing one `PgPool` can never collectively hoard more than `cap`
        // connections and starve direct `&pool` callers.
        if cap == 0
            || self.pool.is_closed()
            || self.effective_query_timeout().is_none()
            || self.pool_checked_out() > cap
        {
            drop(checked);
            return;
        }
        checked.last_used_at = Instant::now();
        let (evicted, cached) = {
            let mut guard = self.idle.lock();
            if self.pool.is_closed() || self.pool_checked_out() > cap {
                (Some(checked), false)
            } else if guard.len() < cap {
                guard.push_back(checked);
                (None, true)
            } else {
                // Keep the freshest connection cached and release the oldest back to `PgPool`.
                let oldest = guard.pop_front();
                guard.push_back(checked);
                (oldest, true)
            }
        };
        drop(evicted);
        if cached {
            self.ensure_reaper_running();
        }
    }

    /// Sends `SELECT pg_cancel_backend($1)` for `backend_pid` from a second
    /// connection, bounded by `self.cancel_answer_wait`. Best-effort; never panics.
    pub async fn cancel_backend(&self, backend_pid: i32) {
        if backend_pid <= 0 {
            return;
        }
        // Prefer an already-open idle connection so a small pool (even 2 connections)
        // never deadlocks waiting for a free slot to send the cancel request.
        if let Some(mut idle_conn) = self.pop_fresh_idle() {
            let res = tokio::time::timeout(
                self.cancel_answer_wait,
                sqlx::query("SELECT pg_cancel_backend($1)")
                    .bind(backend_pid)
                    .execute(&mut *idle_conn.conn),
            )
            .await;
            match res {
                Ok(Ok(_)) => self.checkin(idle_conn),
                Ok(Err(err)) => {
                    tracing::warn!(
                        backend_pid,
                        error = %err,
                        "pg_cancel_backend failed on idle connection"
                    );
                    idle_conn.close_and_drop();
                }
                Err(_) => {
                    tracing::warn!(
                        backend_pid,
                        wait_ms =
                            u64::try_from(self.cancel_answer_wait.as_millis()).unwrap_or(u64::MAX),
                        "pg_cancel_backend timed out on idle connection"
                    );
                    idle_conn.close_and_drop();
                }
            }
            return;
        }

        let acquired = tokio::time::timeout(self.cancel_answer_wait, self.pool.acquire()).await;
        let Ok(Ok(mut conn)) = acquired else {
            tracing::warn!(
                backend_pid,
                "Could not acquire a second PostgreSQL connection to cancel timed-out backend"
            );
            return;
        };
        let res = tokio::time::timeout(
            self.cancel_answer_wait,
            sqlx::query("SELECT pg_cancel_backend($1)")
                .bind(backend_pid)
                .execute(&mut *conn),
        )
        .await;
        match res {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => {
                tracing::warn!(backend_pid, error = %err, "pg_cancel_backend failed");
                conn.close_on_drop();
            }
            Err(_) => {
                tracing::warn!(
                    backend_pid,
                    wait_ms =
                        u64::try_from(self.cancel_answer_wait.as_millis()).unwrap_or(u64::MAX),
                    "pg_cancel_backend timed out"
                );
                conn.close_on_drop();
            }
        }
    }

    /// Runs one statement (or operation) on `checked`, enforcing `limit`:
    /// returns `Ok((result, false))` on normal completion, or `Ok((settled_or_timeout, true))`
    /// when the statement timed out (in which case the caller MUST close `checked` and
    /// never return it to the pool).
    pub async fn run_on_checked<T, F>(
        &self,
        checked: &mut CheckedConnection,
        op: F,
    ) -> (Result<T, sqlx::Error>, bool)
    where
        F: for<'c> FnOnce(&'c mut PgConnection) -> PgConnFuture<'c, T>,
    {
        let Some(limit) = self.effective_query_timeout() else {
            return (op(&mut checked.conn).await, false);
        };
        let backend_pid = checked.backend_pid;
        let mut fut = op(&mut checked.conn);
        match tokio::time::timeout(limit, &mut fut).await {
            Ok(res) => (res, false),
            Err(_) => {
                tracing::warn!(
                    backend_pid,
                    timeout_ms = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
                    "PostgreSQL statement outran DATABASE_QUERY_TIMEOUT_MS; cancelling backend and closing connection"
                );
                let cancel_pool = self.clone();
                tokio::spawn(async move {
                    cancel_pool.cancel_backend(backend_pid).await;
                });
                match tokio::time::timeout(self.cancel_answer_wait, &mut fut).await {
                    Ok(settled) => (settled, true),
                    Err(_) => (Err(query_read_timeout_error()), true),
                }
            }
        }
    }

    /// Checks out a connection, executes `op` under `DATABASE_QUERY_TIMEOUT_MS`, cancels
    /// on PostgreSQL and closes the connection if it times out, and returns healthy
    /// connections to the local PID cache.
    pub async fn execute_with<T, F>(&self, op: F) -> Result<T, sqlx::Error>
    where
        F: for<'c> FnOnce(&'c mut PgConnection) -> PgConnFuture<'c, T>,
    {
        if self.effective_query_timeout().is_none() {
            let mut conn = self.waiters.acquire(&self.pool, self.role).await?;
            return op(&mut conn).await;
        }
        let mut checked = self.checkout().await?;
        let (result, timed_out) = self.run_on_checked(&mut checked, op).await;
        if timed_out {
            if result.is_timeout_err() {
                checked.close_and_drop();
            } else {
                checked.close_now().await;
            }
            return result;
        }
        if is_connection_reusable(&result) {
            self.checkin(checked);
        } else {
            checked.close_and_drop();
        }
        result
    }

    /// Starts an explicit transaction on a [`CheckedConnection`], bounding `BEGIN`
    /// and every statement run through the returned [`TimedTransaction`] by
    /// `DATABASE_QUERY_TIMEOUT_MS`. If any statement times out, the connection is
    /// closed rather than returned to the pool so PostgreSQL rolls back the
    /// transaction automatically.
    pub async fn begin(&self) -> Result<TimedTransaction, sqlx::Error> {
        let mut checked = self.checkout().await?;
        let (begun, timed_out) = self
            .run_on_checked(&mut checked, |conn| {
                Box::pin(async move { sqlx::query("BEGIN").execute(conn).await.map(|_| ()) })
            })
            .await;
        if timed_out {
            if begun.as_ref().is_err_and(is_query_read_timeout) {
                checked.close_and_drop();
            } else {
                checked.close_now().await;
            }
            return Err(begun.err().unwrap_or_else(query_read_timeout_error));
        }
        if let Err(err) = begun {
            checked.close_and_drop();
            return Err(err);
        }
        Ok(TimedTransaction {
            pool: self.clone(),
            checked: Some(checked),
            poisoned: false,
            finished: false,
        })
    }
}

trait ResultErrHelper {
    fn is_timeout_err(&self) -> bool;
}

impl<T> ResultErrHelper for Result<T, sqlx::Error> {
    fn is_timeout_err(&self) -> bool {
        self.as_ref().is_err_and(is_query_read_timeout)
    }
}

/// An explicit PostgreSQL transaction whose statements are each bounded by
/// `DATABASE_QUERY_TIMEOUT_MS` on a [`CancelOnTimeoutPool`].
///
/// Dropping a `TimedTransaction` without calling [`Self::commit`] or
/// [`Self::rollback`] closes the underlying connection (`close_on_drop()`) rather
/// than returning an open transaction to the pool.
pub struct TimedTransaction {
    pool: CancelOnTimeoutPool,
    checked: Option<CheckedConnection>,
    poisoned: bool,
    finished: bool,
}

impl fmt::Debug for TimedTransaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TimedTransaction")
            .field("backend_pid", &self.backend_pid())
            .field("poisoned", &self.poisoned)
            .field("finished", &self.finished)
            .finish()
    }
}

impl TimedTransaction {
    /// Returns the PostgreSQL backend process ID of this transaction's connection.
    pub fn backend_pid(&self) -> Option<i32> {
        self.checked.as_ref().map(CheckedConnection::backend_pid)
    }

    /// Runs one statement inside the transaction under `DATABASE_QUERY_TIMEOUT_MS`.
    /// If a previous statement timed out, refuses without sending (Node's
    /// `StatementNotSentError`).
    pub async fn run<T, F>(&mut self, op: F) -> Result<T, sqlx::Error>
    where
        F: for<'c> FnOnce(&'c mut PgConnection) -> PgConnFuture<'c, T>,
    {
        if self.poisoned {
            return Err(sqlx::Error::Io(std::io::Error::other(
                "The statement was not sent: its database connection is being closed because an earlier statement on it ran past its timeout.",
            )));
        }
        let Some(checked) = self.checked.as_mut() else {
            return Err(sqlx::Error::PoolClosed);
        };
        let (result, timed_out) = self.pool.run_on_checked(checked, op).await;
        if timed_out {
            self.poisoned = true;
            if let Some(conn) = self.checked.take() {
                if result.is_timeout_err() {
                    conn.close_and_drop();
                } else {
                    conn.close_now().await;
                }
            }
        } else if !is_connection_reusable(&result) {
            self.poisoned = true;
            if let Some(conn) = self.checked.take() {
                conn.close_and_drop();
            }
        }
        result
    }

    /// Commits the transaction under `DATABASE_QUERY_TIMEOUT_MS` and returns the
    /// healthy connection to the pool.
    pub async fn commit(mut self) -> Result<(), sqlx::Error> {
        if self.poisoned {
            self.finished = true;
            if let Some(conn) = self.checked.take() {
                conn.close_and_drop();
            }
            return Err(sqlx::Error::Io(std::io::Error::other(
                "The statement was not sent: its database connection is being closed because an earlier statement on it ran past its timeout.",
            )));
        }
        let res = self
            .run(|conn| {
                Box::pin(async move { sqlx::query("COMMIT").execute(conn).await.map(|_| ()) })
            })
            .await;
        self.finished = true;
        if let Some(conn) = self.checked.take() {
            if res.is_ok() && !self.poisoned {
                self.pool.checkin(conn);
            } else {
                conn.close_and_drop();
            }
        }
        res
    }

    /// Rolls back the transaction (closing the connection if rollback fails or a
    /// prior statement timed out).
    pub async fn rollback(mut self) -> Result<(), sqlx::Error> {
        self.finished = true;
        if self.poisoned {
            if let Some(conn) = self.checked.take() {
                conn.close_and_drop();
            }
            return Ok(());
        }
        let Some(mut checked) = self.checked.take() else {
            return Ok(());
        };
        let (res, timed_out) = self
            .pool
            .run_on_checked(&mut checked, |conn| {
                Box::pin(async move { sqlx::query("ROLLBACK").execute(conn).await.map(|_| ()) })
            })
            .await;
        if timed_out || res.is_err() {
            checked.close_and_drop();
            res
        } else {
            self.pool.checkin(checked);
            Ok(())
        }
    }
}

impl Drop for TimedTransaction {
    fn drop(&mut self) {
        if !self.finished {
            if let Some(conn) = self.checked.take() {
                // Never return an uncommitted or poisoned transaction to the pool.
                conn.close_and_drop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_statement_wait_adds_cancel_answer_wait_only_when_positive() {
        assert_eq!(longest_statement_wait_ms(0), 0);
        assert_eq!(longest_statement_wait_ms(35_000), 40_000);
        assert_eq!(
            longest_statement_wait_ms(1_000),
            1_000 + CANCEL_ANSWER_WAIT_MS
        );
    }

    #[test]
    fn query_read_timeout_error_matches_nodes_message() {
        let err = query_read_timeout_error();
        assert!(is_query_read_timeout(&err));
        assert!(err.to_string().contains(QUERY_READ_TIMEOUT_MESSAGE));
        assert!(!is_query_read_timeout(&sqlx::Error::RowNotFound));
    }

    #[test]
    fn process_default_query_timeout_round_trips() {
        set_default_query_timeout(Some(Duration::from_secs(35)));
        assert_eq!(default_query_timeout(), Some(Duration::from_secs(35)));
        set_default_query_timeout(Some(Duration::ZERO));
        assert_eq!(default_query_timeout(), None);
        set_default_query_timeout(None);
        assert_eq!(default_query_timeout(), None);
    }
}
