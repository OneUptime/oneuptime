//! The pool, and the limit its connections have.

use crate::answer::last_answer_wait;
use crate::connection::{Named, PgConnection};
use crate::transaction::{Lent, Transaction};
use crate::watcher::{StatementWatcher, Watched};
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use futures::TryStreamExt;
use parking_lot::Mutex;
use sqlx_driver::postgres::{PgConnectOptions, PgQueryResult, PgRow, PgStatement, PgTypeInfo};
use sqlx_driver::{Either, Error, Execute, Executor, Postgres, SqlStr};
use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use sqlx_driver::pool::*;

/// How long PostgreSQL has to answer over an idle connection before it is lent: less than an
/// acquire has in all, so that another connection can still be opened.
const IDLE_ANSWER_WAIT: Duration = Duration::from_secs(3);

/// The same over a connection that was idle already when another one fell silent: PostgreSQL's
/// machine is probably gone, and whoever works through many statements must not wait for each of
/// the connections to it.
const SUSPECT_ANSWER_WAIT: Duration = Duration::from_millis(300);

/// A pool of connections to PostgreSQL: sqlx's, with a limit on how long they may stay silent
/// ([`PgPoolOptions::answer_within`]).
#[derive(Clone)]
pub struct PgPool {
    pool: sqlx_driver::PgPool,
    within: Option<Duration>,
    watcher: Option<Arc<dyn StatementWatcher>>,
    /// How many wait for a connection.
    waiting: Arc<AtomicUsize>,
}

impl fmt::Debug for PgPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgPool")
            .field("pool", &self.pool)
            .field("within", &self.within)
            .finish()
    }
}

impl PgPool {
    /// A pool with sqlx's own settings, and one connection already open.
    pub async fn connect(url: &str) -> Result<Self, Error> {
        PgPoolOptions::new().connect(url).await
    }

    /// The same, opened with `options`.
    pub async fn connect_with(options: PgConnectOptions) -> Result<Self, Error> {
        PgPoolOptions::new().connect_with(options).await
    }

    /// A pool with sqlx's own settings, which opens its connections when they are needed.
    pub fn connect_lazy(url: &str) -> Result<Self, Error> {
        PgPoolOptions::new().connect_lazy(url)
    }

    /// The same, opened with `options`.
    pub fn connect_lazy_with(options: PgConnectOptions) -> Self {
        PgPoolOptions::new().connect_lazy_with(options)
    }

    pub(crate) fn driver(&self) -> &sqlx_driver::PgPool {
        &self.pool
    }

    fn lends(&self, connection: sqlx_driver::pool::PoolConnection<Postgres>) -> PoolConnection {
        PoolConnection {
            connection: PgConnection::lent(connection, self),
            database: PhantomData,
        }
    }

    /// How long PostgreSQL has for its next answer over a connection it lends.
    pub(crate) fn limit(&self) -> Option<Duration> {
        self.within
    }

    pub(crate) fn watcher(&self) -> Option<&Arc<dyn StatementWatcher>> {
        self.watcher.as_ref()
    }

    /// Counts the caller as one who waits, when all connections are lent and no more are opened.
    fn wait_for_one(&self) -> Option<WaitsForOne> {
        let is_full = self.size() >= self.options().get_max_connections();
        (is_full && self.num_idle() == 0).then(|| {
            self.waiting.fetch_add(1, Ordering::AcqRel);
            WaitsForOne(Arc::clone(&self.waiting))
        })
    }

    /// A connection, once one is free.
    pub fn acquire(
        &self,
    ) -> impl Future<Output = Result<PoolConnection<Postgres>, Error>> + Send + 'static {
        let pool = self.clone();
        async move {
            let waits = pool.wait_for_one();
            let connection = pool.pool.acquire().await;
            drop(waits);
            match connection {
                Ok(connection) => Ok(pool.lends(connection)),
                Err(error) => {
                    if let Some(watcher) = pool.watcher() {
                        watcher.not_lent(&error);
                    }
                    Err(error)
                }
            }
        }
    }

    /// A connection that is idle now, if there is one.
    pub fn try_acquire(&self) -> Option<PoolConnection<Postgres>> {
        self.pool
            .try_acquire()
            .map(|connection| self.lends(connection))
    }

    /// A transaction on a connection of its own.
    pub async fn begin(&self) -> Result<Transaction<'static, Postgres>, Error> {
        Transaction::begin(Lent::Pooled(self.acquire().await?)).await
    }

    /// Closes the pool: it lends no connection any more, and the future waits until all are
    /// back.
    pub fn close(&self) -> impl Future<Output = ()> + '_ {
        self.pool.close()
    }

    /// Whether [`close`](Self::close) was called.
    pub fn is_closed(&self) -> bool {
        self.pool.is_closed()
    }

    /// Ends once the pool is closed.
    pub fn close_event(&self) -> CloseEvent {
        self.pool.close_event()
    }

    /// How many connections it has, lent or idle.
    pub fn size(&self) -> u32 {
        self.pool.size()
    }

    /// How many of them are idle.
    pub fn num_idle(&self) -> usize {
        self.pool.num_idle()
    }

    /// How many wait for one now, as all are lent.
    pub fn num_waiting(&self) -> usize {
        self.waiting.load(Ordering::Acquire)
    }

    /// How it opens its connections.
    pub fn connect_options(&self) -> Arc<PgConnectOptions> {
        self.pool.connect_options()
    }

    /// Opens its next connections with `options`; those there are stay as they are.
    pub fn set_connect_options(&self, options: PgConnectOptions) {
        self.pool.set_connect_options(options);
    }

    /// Its sizes and timings.
    pub fn options(&self) -> &sqlx_driver::postgres::PgPoolOptions {
        self.pool.options()
    }
}

/// One of those who wait for a connection, until it is dropped.
struct WaitsForOne(Arc<AtomicUsize>);

impl Drop for WaitsForOne {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// How a [`PgPool`] is made: sqlx's settings, the limit and the watcher.
#[derive(Clone, Default)]
pub struct PgPoolOptions {
    options: sqlx_driver::postgres::PgPoolOptions,
    within: Option<Duration>,
    watcher: Option<Arc<dyn StatementWatcher>>,
}

impl fmt::Debug for PgPoolOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgPoolOptions")
            .field("options", &self.options)
            .field("within", &self.within)
            .field("is_watched", &self.watcher.is_some())
            .finish()
    }
}

impl PgPoolOptions {
    /// sqlx's own settings, and no limit.
    pub fn new() -> Self {
        Self::default()
    }

    /// How long PostgreSQL has for its next answer over one of the pool's connections: to a
    /// statement, with the next row of a long result, to `BEGIN` and `COMMIT`. Then PostgreSQL
    /// is asked over another connection to stop the statement, which fails with
    /// [`query_read_timeout`](crate::query_read_timeout), and the connection is closed instead
    /// of going back to the pool. `None` waits for ever, as sqlx does.
    ///
    /// Such a pool also tests a connection itself before it lends it, and does not ask
    /// [`before_acquire`](Self::before_acquire).
    pub fn answer_within(mut self, limit: Option<Duration>) -> Self {
        self.within = limit;
        self
    }

    /// Who is told of every statement over the pool's connections, and of every connection it
    /// could not lend.
    pub fn watched_by(mut self, watcher: Arc<dyn StatementWatcher>) -> Self {
        self.watcher = Some(watcher);
        self
    }

    /// The most connections it has at a time.
    pub fn max_connections(mut self, max: u32) -> Self {
        self.options = self.options.max_connections(max);
        self
    }

    /// How many connections it keeps open.
    pub fn min_connections(mut self, min: u32) -> Self {
        self.options = self.options.min_connections(min);
        self
    }

    /// How long [`PgPool::acquire`] waits for a connection.
    pub fn acquire_timeout(mut self, timeout: Duration) -> Self {
        self.options = self.options.acquire_timeout(timeout);
        self
    }

    /// How old a connection gets.
    pub fn max_lifetime(mut self, lifetime: impl Into<Option<Duration>>) -> Self {
        self.options = self.options.max_lifetime(lifetime);
        self
    }

    /// How long an idle connection is kept.
    pub fn idle_timeout(mut self, timeout: impl Into<Option<Duration>>) -> Self {
        self.options = self.options.idle_timeout(timeout);
        self
    }

    /// Whether an idle connection is tested before it is lent.
    pub fn test_before_acquire(mut self, test: bool) -> Self {
        self.options = self.options.test_before_acquire(test);
        self
    }

    /// What is done with each new connection.
    pub fn after_connect<F>(mut self, callback: F) -> Self
    where
        for<'c> F: Fn(
                &'c mut sqlx_driver::PgConnection,
                PoolConnectionMetadata,
            ) -> BoxFuture<'c, Result<(), Error>>
            + Send
            + Sync
            + 'static,
    {
        self.options = self.options.after_connect(callback);
        self
    }

    /// What is asked of an idle connection before it is lent; `false` closes it.
    pub fn before_acquire<F>(mut self, callback: F) -> Self
    where
        for<'c> F: Fn(
                &'c mut sqlx_driver::PgConnection,
                PoolConnectionMetadata,
            ) -> BoxFuture<'c, Result<bool, Error>>
            + Send
            + Sync
            + 'static,
    {
        self.options = self.options.before_acquire(callback);
        self
    }

    /// The pool on the database `url` names, with one connection already open.
    pub async fn connect(self, url: &str) -> Result<PgPool, Error> {
        self.connect_with(url.parse()?).await
    }

    /// The same, opened with `options`.
    pub async fn connect_with(self, options: PgConnectOptions) -> Result<PgPool, Error> {
        let watcher = self.watcher.clone();
        let (settings, within) = self.settings();
        let pool = settings.connect_with(options).await?;
        Ok(PgPool {
            pool,
            within,
            watcher,
            waiting: Arc::default(),
        })
    }

    /// The pool on the database `url` names, which opens its connections when they are needed.
    pub fn connect_lazy(self, url: &str) -> Result<PgPool, Error> {
        Ok(self.connect_lazy_with(url.parse()?))
    }

    /// The same, opened with `options`.
    pub fn connect_lazy_with(self, options: PgConnectOptions) -> PgPool {
        let watcher = self.watcher.clone();
        let (settings, within) = self.settings();
        PgPool {
            pool: settings.connect_lazy_with(options),
            within,
            watcher,
            waiting: Arc::default(),
        }
    }

    /// sqlx's settings with a test of idle connections that ends, and the limit.
    fn settings(self) -> (sqlx_driver::postgres::PgPoolOptions, Option<Duration>) {
        let Some(within) = self.within.filter(|within| !within.is_zero()) else {
            return (self.options, None);
        };
        let idle = Arc::new(IdleTest {
            time: last_answer_wait(within).min(IDLE_ANSWER_WAIT),
            silent_at: Mutex::new(None),
        });
        let tested =
            self.options
                .test_before_acquire(false)
                .before_acquire(move |connection, about| {
                    let idle = Arc::clone(&idle);
                    Box::pin(async move { Ok(idle.is_well(connection, about.idle_for).await) })
                });
        (tested, Some(within))
    }
}

/// The test of an idle connection before it is lent.
struct IdleTest {
    /// How long PostgreSQL has for its answer.
    time: Duration,
    /// When it last gave none.
    silent_at: Mutex<Option<Instant>>,
}

impl IdleTest {
    /// Whether PostgreSQL answers over a connection that was idle for `idle_for`. One it does not
    /// answer over is closed, and another one opened in its place.
    async fn is_well(
        &self,
        connection: &mut sqlx_driver::PgConnection,
        idle_for: Duration,
    ) -> bool {
        let silent_since = self.silent_at.lock().map(|silent_at| silent_at.elapsed());
        let time = if silent_since.is_some_and(|since| since < idle_for) {
            self.time.min(SUSPECT_ANSWER_WAIT)
        } else {
            self.time
        };
        match tokio::time::timeout(time, sqlx_driver::Connection::ping(connection)).await {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                tracing::info!(%error, "PostgreSQL closed an idle connection");
                false
            }
            Err(_) => {
                *self.silent_at.lock() = Some(Instant::now());
                tracing::warn!(
                    "PostgreSQL does not answer over an idle connection. Another one takes its place."
                );
                false
            }
        }
    }
}

impl<'p> Executor<'p> for &'_ PgPool {
    type Database = Postgres;

    fn fetch_many<'e, 'q, E>(
        self,
        query: E,
    ) -> BoxStream<'e, Result<Either<PgQueryResult, PgRow>, Error>>
    where
        'p: 'e,
        'q: 'e,
        E: 'q + Execute<'q, Postgres>,
    {
        let pool = self.clone();
        let query = Named::new(query);
        // From here, not from when a connection is free: the wait for it is the statement's too.
        let statement = Watched::by(self.watcher(), query.text());
        statement.answers(Box::pin(sqlx_core::try_stream! {
            let mut connection = pool.acquire().await?;
            let mut answers = connection.unwatched().fetch_many(query);
            while let Some(answer) = answers.try_next().await? {
                r#yield!(answer);
            }
            Ok(())
        }))
    }

    fn fetch_optional<'e, 'q, E>(self, query: E) -> BoxFuture<'e, Result<Option<PgRow>, Error>>
    where
        'p: 'e,
        'q: 'e,
        E: 'q + Execute<'q, Postgres>,
    {
        let pool = self.clone();
        let query = Named::new(query);
        let statement = Watched::by(self.watcher(), query.text());
        Box::pin(statement.answered(async move {
            pool.acquire()
                .await?
                .unwatched()
                .fetch_optional(query)
                .await
        }))
    }

    fn prepare_with<'e>(
        self,
        sql: SqlStr,
        parameters: &'e [PgTypeInfo],
    ) -> BoxFuture<'e, Result<PgStatement, Error>>
    where
        'p: 'e,
    {
        let pool = self.clone();
        Box::pin(async move { pool.acquire().await?.prepare_with(sql, parameters).await })
    }
}

/// A connection a [`PgPool`] lent. It goes back when it is dropped.
pub struct PoolConnection<DB = Postgres> {
    connection: PgConnection,
    database: PhantomData<DB>,
}

impl PoolConnection<Postgres> {
    /// Closes it instead of giving it back when it is dropped.
    pub fn close_on_drop(&mut self) {
        self.connection.close_on_drop();
    }

    /// Closes it now, and tells PostgreSQL so.
    pub async fn close(self) -> Result<(), Error> {
        crate::Connection::close(self.connection).await
    }

    /// Takes it out of the pool, which may open another one in its place.
    pub fn detach(self) -> PgConnection {
        let mut connection = self.connection;
        connection.detach();
        connection
    }

    /// Gives it back now, and waits until it is.
    pub fn return_to_pool(&mut self) -> impl Future<Output = ()> + Send + 'static {
        self.connection.give_back()
    }
}

impl<DB> fmt::Debug for PoolConnection<DB> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoolConnection")
            .field("connection", &self.connection)
            .finish()
    }
}

impl Deref for PoolConnection<Postgres> {
    type Target = PgConnection;

    fn deref(&self) -> &PgConnection {
        &self.connection
    }
}

impl DerefMut for PoolConnection<Postgres> {
    fn deref_mut(&mut self) -> &mut PgConnection {
        &mut self.connection
    }
}

impl AsMut<PgConnection> for PoolConnection<Postgres> {
    fn as_mut(&mut self) -> &mut PgConnection {
        &mut self.connection
    }
}
