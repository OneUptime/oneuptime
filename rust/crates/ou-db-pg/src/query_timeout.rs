//! The connections the services' statements run on, and how long a statement may take
//! (`DATABASE_QUERY_TIMEOUT_MS`, Node's `CancelOnTimeoutClient.ts`, #15434).
//!
//! PostgreSQL's own limit (`DATABASE_STATEMENT_TIMEOUT_MS`) is asked for when a connection is
//! opened. A pooler may leave that out (PgBouncer does), and it is of no use over a connection
//! that went silent. So the connection has a limit too ([`PgConnection::answer_within`]): past
//! it the statement is stopped on the server, and the connection is closed. PostgreSQL rolls
//! back what was begun over it, and no other request gets it.
//!
//! [`CancelOnTimeoutPool`] also keeps a few connections for its next statements, so that
//! whoever works through many of them does not have the pool test one before each.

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

/// Maximum duration a connection stays in the local idle queue before the background reaper
/// releases it back to `sqlx::PgPool` so the pool's own idle/lifetime policies and other pool
/// callers are never starved.
const LOCAL_IDLE_HOLD_MAX: Duration = Duration::from_secs(2);

/// How often the active reaper checks locally cached idle connections for expiry
/// or `PgPool` pressure while any wrapper holds an idle connection.
const LOCAL_IDLE_REAPER_POLL: Duration = Duration::from_millis(100);

/// Upper bound on how many idle connections may be held locally across wrappers sharing the
/// same `PgPool`.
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

/// Returns `true` when `error` is a client-side `Query read timeout`: PostgreSQL answered
/// neither the statement nor the request to stop it, whichever pool asked.
pub fn is_query_read_timeout(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Io(io) => {
            io.kind() == std::io::ErrorKind::TimedOut
                && io.to_string().contains(sqlx::QUERY_READ_TIMEOUT_MESSAGE)
        }
        _ => false,
    }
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

/// Why a transaction sends nothing more once its connection was closed.
fn not_sent() -> sqlx::Error {
    sqlx::Error::Io(std::io::Error::other(
        "The statement was not sent: PostgreSQL did not answer an earlier one of its transaction, whose connection was closed.",
    ))
}

/// A connection of the pool, and how long it is held and idle.
#[derive(Debug)]
pub(crate) struct CheckedConnection {
    conn: PoolConnection<Postgres>,
    acquired_at: Instant,
    last_used_at: Instant,
}

impl CheckedConnection {
    pub(crate) fn connection_mut(&mut self) -> &mut PgConnection {
        &mut self.conn
    }

    /// Whether PostgreSQL did not answer over it in time.
    pub(crate) fn is_given_up(&self) -> bool {
        self.conn.is_given_up()
    }

    /// Whether another statement may be sent over it after one that ended with `result`.
    fn is_well_after<T>(&self, result: &Result<T, sqlx::Error>) -> bool {
        !self.is_given_up() && is_connection_reusable(result)
    }

    /// Closes it instead of giving it back.
    fn close(mut self) {
        self.conn.close_on_drop();
    }
}

/// Wrapper over a [`PgPool`] that enforces `DATABASE_QUERY_TIMEOUT_MS` per statement and closes
/// the connection of one that outran it instead of returning it to the pool.
#[derive(Clone)]
pub struct CancelOnTimeoutPool {
    pool: PgPool,
    /// `Some(explicit)` overrides process default (`Some(None)` explicitly disables);
    /// `None` reads [`default_query_timeout`] dynamically.
    explicit_query_timeout: Option<Option<Duration>>,
    idle: Arc<Mutex<VecDeque<CheckedConnection>>>,
    reaper_running: Arc<AtomicBool>,
    waiters: PgPoolWaiters,
    role: DbPoolRole,
}

impl fmt::Debug for CancelOnTimeoutPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancelOnTimeoutPool")
            .field("query_timeout", &self.effective_query_timeout())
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
            idle: Arc::new(Mutex::new(VecDeque::new())),
            reaper_running: Arc::new(AtomicBool::new(false)),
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
            idle: Arc::new(Mutex::new(VecDeque::new())),
            reaper_running: Arc::new(AtomicBool::new(false)),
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

    /// Releases all locally cached idle connections back to `PgPool`, which tests them.
    fn clear_idle(&self) {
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

    /// Checks out a connection, with the limit of this wrapper.
    pub(crate) async fn checkout(&self) -> Result<CheckedConnection, sqlx::Error> {
        let mut checked = match self.pop_fresh_idle() {
            Some(cached) => cached,
            None => {
                let conn = self.waiters.acquire(&self.pool, self.role).await?;
                let now = Instant::now();
                CheckedConnection {
                    conn,
                    acquired_at: now,
                    last_used_at: now,
                }
            }
        };
        if let Some(limit) = self.explicit_query_timeout {
            checked.conn.answer_within(limit);
        } else if let Some(limit) = default_query_timeout() {
            checked.conn.answer_within(Some(limit));
        }
        Ok(checked)
    }

    /// Returns `checked` after a statement that ended with `result`, or closes it when nothing
    /// more can be sent over it. The others cached here may be dead by then as well: the pool
    /// tests them.
    pub(crate) fn give_back<T>(&self, checked: CheckedConnection, result: &Result<T, sqlx::Error>) {
        if checked.is_well_after(result) {
            self.checkin(checked);
        } else {
            checked.close();
            self.clear_idle();
        }
    }

    /// Returns a healthy, non-timed-out connection to the bounded local cache (or releases it
    /// directly back to `PgPool` when the pool-wide checked-out budget is full, the local cache
    /// is full, or the pool is closing).
    fn checkin(&self, mut checked: CheckedConnection) {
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

    /// Runs `op` on a connection of its own, each of its statements under
    /// `DATABASE_QUERY_TIMEOUT_MS`.
    pub async fn execute_with<T, F>(&self, op: F) -> Result<T, sqlx::Error>
    where
        F: for<'c> FnOnce(&'c mut PgConnection) -> PgConnFuture<'c, T>,
    {
        let mut checked = self.checkout().await?;
        let result = op(&mut checked.conn).await;
        self.give_back(checked, &result);
        result
    }

    /// Starts an explicit transaction on a connection of its own, bounding `BEGIN` and every
    /// statement run through the returned [`TimedTransaction`] by `DATABASE_QUERY_TIMEOUT_MS`.
    pub async fn begin(&self) -> Result<TimedTransaction, sqlx::Error> {
        let mut transaction = TimedTransaction {
            pool: self.clone(),
            checked: Some(self.checkout().await?),
        };
        transaction
            .run(|conn| Box::pin(async move { run_command(conn, "BEGIN").await }))
            .await?;
        Ok(transaction)
    }
}

async fn run_command(conn: &mut PgConnection, command: &'static str) -> Result<(), sqlx::Error> {
    sqlx::query(command).execute(conn).await.map(|_| ())
}

/// An explicit PostgreSQL transaction whose statements are each bounded by
/// `DATABASE_QUERY_TIMEOUT_MS` on a [`CancelOnTimeoutPool`].
///
/// Dropping a `TimedTransaction` without calling [`Self::commit`] or [`Self::rollback`] closes
/// the underlying connection rather than returning an open transaction to the pool.
pub struct TimedTransaction {
    pool: CancelOnTimeoutPool,
    /// `None` once a statement was not answered: PostgreSQL rolls back what a closed connection
    /// had begun.
    checked: Option<CheckedConnection>,
}

impl fmt::Debug for TimedTransaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TimedTransaction")
            .field("is_open", &self.checked.is_some())
            .finish_non_exhaustive()
    }
}

impl TimedTransaction {
    /// Runs one statement inside the transaction under `DATABASE_QUERY_TIMEOUT_MS`. After one
    /// that was not answered it is refused without being sent (Node's `StatementNotSentError`).
    pub async fn run<T, F>(&mut self, op: F) -> Result<T, sqlx::Error>
    where
        F: for<'c> FnOnce(&'c mut PgConnection) -> PgConnFuture<'c, T>,
    {
        // It stays here meanwhile: a caller who goes away drops the transaction, which closes it.
        let checked = self.checked.as_mut().ok_or_else(not_sent)?;
        let result = op(&mut checked.conn).await;
        if !checked.is_well_after(&result) {
            if let Some(checked) = self.checked.take() {
                self.pool.give_back(checked, &result);
            }
        }
        result
    }

    /// Commits the transaction under `DATABASE_QUERY_TIMEOUT_MS` and returns the healthy
    /// connection to the pool.
    pub async fn commit(mut self) -> Result<(), sqlx::Error> {
        self.run(|conn| Box::pin(async move { run_command(conn, "COMMIT").await }))
            .await?;
        if let Some(checked) = self.checked.take() {
            self.pool.checkin(checked);
        }
        Ok(())
    }

    /// Rolls back the transaction (closing the connection if rollback fails).
    pub async fn rollback(mut self) -> Result<(), sqlx::Error> {
        if self.checked.is_none() {
            return Ok(());
        }
        self.run(|conn| Box::pin(async move { run_command(conn, "ROLLBACK").await }))
            .await?;
        if let Some(checked) = self.checked.take() {
            self.pool.checkin(checked);
        }
        Ok(())
    }
}

impl Drop for TimedTransaction {
    fn drop(&mut self) {
        if let Some(checked) = self.checked.take() {
            checked.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_read_timeout_error_matches_nodes_message() {
        let err = sqlx::query_read_timeout();
        assert!(is_query_read_timeout(&err));
        assert!(err.to_string().contains(sqlx::QUERY_READ_TIMEOUT_MESSAGE));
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
