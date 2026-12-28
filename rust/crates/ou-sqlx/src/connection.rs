//! A connection to PostgreSQL, and how one is opened.

use crate::answer::{answered, last_answer_wait, Answers, Limit, Wait, Watch};
use crate::pool::PgPool;
use crate::transaction::{Lent, Transaction};
use crate::watcher::{StatementWatcher, Watched};
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream};
use log::LevelFilter;
use sqlx_core::transaction::TransactionManager;
use sqlx_driver::error::BoxDynError;
use sqlx_driver::postgres::{
    PgArguments, PgConnectOptions, PgQueryResult, PgRow, PgStatement, PgTransactionManager,
    PgTypeInfo,
};
use sqlx_driver::{Either, Error, Execute, Executor, Postgres, SqlStr};
use std::fmt;
use std::future::Future;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Handle;
use url::Url;

/// One connection to PostgreSQL: sqlx's, with the limit of the pool that lent it.
pub struct PgConnection {
    held: Option<Held>,
    /// The server's pool, whether it lent the connection or gave it away.
    server: Option<sqlx_driver::PgPool>,
    /// How long PostgreSQL has for its next answer. `None`: for ever, as with sqlx.
    within: Option<Duration>,
    /// The same when the connection is given back: its pool's limit.
    back_within: Option<Duration>,
    closes: bool,
    watch: Watch,
    /// Who is told of what it is asked.
    watcher: Option<Arc<dyn StatementWatcher>>,
}

enum Held {
    Own(sqlx_driver::PgConnection),
    Pooled(sqlx_driver::pool::PoolConnection<Postgres>),
}

impl fmt::Debug for PgConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgConnection")
            .field("within", &self.within)
            .field("watch", &self.watch)
            .finish_non_exhaustive()
    }
}

impl From<sqlx_driver::PgConnection> for PgConnection {
    fn from(connection: sqlx_driver::PgConnection) -> Self {
        Self {
            held: Some(Held::Own(connection)),
            server: None,
            within: None,
            back_within: None,
            closes: false,
            watch: Watch::default(),
            watcher: None,
        }
    }
}

impl PgConnection {
    /// One of `pool`'s connections, whose answers come within its limit.
    pub(crate) fn lent(
        connection: sqlx_driver::pool::PoolConnection<Postgres>,
        pool: &PgPool,
    ) -> Self {
        Self {
            held: Some(Held::Pooled(connection)),
            server: Some(pool.driver().clone()),
            within: pool.limit(),
            back_within: pool.limit(),
            closes: false,
            watch: Watch::default(),
            watcher: pool.watcher().cloned(),
        }
    }

    /// The same connection, for a statement the pool's watcher was already told of.
    pub(crate) fn unwatched(&mut self) -> &mut Self {
        self.watcher = None;
        self
    }

    /// How long PostgreSQL has for its next answer over this connection from now on, in place
    /// of its pool's limit; `None` waits for ever. For a statement that takes long on purpose,
    /// or a caller that has a limit of its own.
    pub fn answer_within(&mut self, limit: Option<Duration>) {
        self.within = limit;
    }

    /// Takes the connection out of its pool.
    pub(crate) fn detach(&mut self) {
        self.held = match self.held.take() {
            Some(Held::Pooled(pooled)) => Some(Held::Own(pooled.detach())),
            own => own,
        };
    }

    pub(crate) fn close_on_drop(&mut self) {
        self.closes = true;
    }

    /// The connection, to ask PostgreSQL something, with what bounds the wait for its answer.
    pub(crate) fn ready(&mut self) -> Result<Ready<'_>, Error> {
        self.watch.may_ask()?;
        let limit = self.within.map(|within| Limit {
            within,
            server: self.server.clone(),
        });
        let connection = match &mut self.held {
            Some(Held::Own(connection)) => connection,
            Some(Held::Pooled(connection)) => &mut **connection,
            None => return Err(Error::PoolClosed),
        };
        Ok(Ready {
            connection,
            limit,
            watch: &mut self.watch,
            watcher: self.watcher.as_ref(),
        })
    }

    /// Whether PostgreSQL did not answer over it in time: nothing more is asked over it, and it
    /// is closed instead of going back to its pool.
    pub fn is_given_up(&self) -> bool {
        self.watch.is_given_up()
    }

    /// Gives the connection back to its pool once PostgreSQL answers that it is well, which it
    /// also has a limited time for. Without an answer the connection is closed, and its place
    /// in the pool is free.
    pub(crate) fn give_back(&mut self) -> impl Future<Output = ()> + Send + 'static {
        let back = match self.held.take() {
            Some(Held::Pooled(mut pooled)) => Some(pooled.return_to_pool()),
            _ => None,
        };
        let time = self.back_within.map(|within| self.watch.time_left(within));
        async move {
            match (back, time) {
                (None, _) => {}
                (Some(back), None) => back.await,
                (Some(back), Some(time)) => {
                    if tokio::time::timeout(time, back).await.is_err() {
                        tracing::warn!(
                            waited_seconds = time.as_secs_f64(),
                            "PostgreSQL does not answer over a connection that was given back. It is closed, and another one takes its place."
                        );
                    }
                }
            }
        }
    }
}

impl Drop for PgConnection {
    fn drop(&mut self) {
        let Some(Held::Pooled(mut pooled)) = self.held.take() else {
            return;
        };
        if self.watch.is_given_up() {
            // Nobody answers a goodbye either: its place is free at once.
            drop(pooled.detach());
        } else if self.closes {
            pooled.close_on_drop();
        } else if self.back_within.is_some() {
            self.held = Some(Held::Pooled(pooled));
            let back = self.give_back();
            // Without a runtime nothing can wait: it is closed.
            if let Ok(runtime) = Handle::try_current() {
                runtime.spawn(back);
            }
        }
    }
}

/// What a statement needs of its connection.
pub(crate) struct Ready<'c> {
    connection: &'c mut sqlx_driver::PgConnection,
    limit: Option<Limit>,
    watch: &'c mut Watch,
    watcher: Option<&'c Arc<dyn StatementWatcher>>,
}

impl<'c> Ready<'c> {
    pub(crate) fn connection(self) -> &'c mut sqlx_driver::PgConnection {
        self.connection
    }

    /// How many transactions are open on it: one, and its savepoints.
    pub(crate) fn transaction_depth(&self) -> usize {
        PgTransactionManager::get_transaction_depth(self.connection)
    }

    /// What `ask` hears from PostgreSQL, within the limit. `statement` is what it asks.
    pub(crate) async fn ask<T, A>(
        self,
        statement: SqlStr,
        ask: impl FnOnce(&'c mut sqlx_driver::PgConnection) -> A,
    ) -> Result<T, Error>
    where
        A: Future<Output = Result<T, Error>>,
    {
        let answer = ask(self.connection);
        match self.limit {
            Some(limit) => answered(Wait::new(self.watch, limit, statement), answer).await,
            None => answer.await,
        }
    }

    /// The same, of which the pool's watcher is told.
    pub(crate) async fn ask_watched<T, A>(
        self,
        statement: SqlStr,
        ask: impl FnOnce(&'c mut sqlx_driver::PgConnection) -> A,
    ) -> Result<T, Error>
    where
        A: Future<Output = Result<T, Error>>,
    {
        let watched = Watched::by(self.watcher, statement.as_str());
        watched.answered(self.ask(statement, ask)).await
    }
}

/// A query whose text is known too: what PostgreSQL is asked to stop, and a watcher is told of.
pub(crate) struct Named {
    sql: SqlStr,
    statement: Option<PgStatement>,
    arguments: Option<Result<Option<PgArguments>, BoxDynError>>,
    persistent: bool,
}

impl Named {
    pub(crate) fn new<'q>(mut query: impl Execute<'q, Postgres>) -> Self {
        Self {
            statement: query.statement().cloned(),
            arguments: Some(query.take_arguments()),
            persistent: query.persistent(),
            sql: query.sql(),
        }
    }

    pub(crate) fn text(&self) -> &str {
        self.sql.as_str()
    }
}

impl Execute<'_, Postgres> for Named {
    fn sql(self) -> SqlStr {
        self.sql
    }

    fn statement(&self) -> Option<&PgStatement> {
        self.statement.as_ref()
    }

    fn take_arguments(&mut self) -> Result<Option<PgArguments>, BoxDynError> {
        self.arguments.take().unwrap_or(Ok(None))
    }

    fn persistent(&self) -> bool {
        self.persistent
    }
}

impl<'c> Executor<'c> for &'c mut PgConnection {
    type Database = Postgres;

    fn fetch_many<'e, 'q, E>(
        self,
        query: E,
    ) -> BoxStream<'e, Result<Either<PgQueryResult, PgRow>, Error>>
    where
        'c: 'e,
        'q: 'e,
        E: 'q + Execute<'q, Postgres>,
    {
        let query = Named::new(query);
        let watched = Watched::by(self.watcher.as_ref(), query.text());
        watched.answers(match self.ready() {
            Err(error) => Box::pin(stream::iter([Err(error)])),
            Ok(Ready {
                connection,
                limit: Some(limit),
                watch,
                ..
            }) => {
                let wait = Wait::new(watch, limit, query.sql.clone());
                Box::pin(Answers::new(connection.fetch_many(query), wait))
            }
            Ok(ready) => ready.connection.fetch_many(query),
        })
    }

    fn fetch_optional<'e, 'q, E>(self, query: E) -> BoxFuture<'e, Result<Option<PgRow>, Error>>
    where
        'c: 'e,
        'q: 'e,
        E: 'q + Execute<'q, Postgres>,
    {
        let query = Named::new(query);
        let watched = Watched::by(self.watcher.as_ref(), query.text());
        Box::pin(watched.answered(async move {
            let statement = query.sql.clone();
            self.ready()?
                .ask(statement, |connection| connection.fetch_optional(query))
                .await
        }))
    }

    fn prepare_with<'e>(
        self,
        sql: SqlStr,
        parameters: &'e [PgTypeInfo],
    ) -> BoxFuture<'e, Result<PgStatement, Error>>
    where
        'c: 'e,
    {
        Box::pin(async move {
            let statement = sql.clone();
            self.ready()?
                .ask(statement, |connection| {
                    connection.prepare_with(sql, parameters)
                })
                .await
        })
    }
}

/// A connection to a database, opened by itself or lent by a pool (sqlx's `Connection`).
pub trait Connection: Send + Sized {
    /// How it is opened.
    type Options: ConnectOptions<Connection = Self>;
    /// What [`begin`](Self::begin) starts.
    type Transaction<'c>
    where
        Self: 'c;

    /// Opens one, to the database `url` names.
    fn connect(url: &str) -> impl Future<Output = Result<Self, Error>> + Send + 'static
    where
        Self: 'static,
    {
        let options = url.parse::<Self::Options>();
        async move { Self::connect_with(&options?).await }
    }

    /// Opens one with `options`.
    fn connect_with(
        options: &Self::Options,
    ) -> impl Future<Output = Result<Self, Error>> + Send + '_ {
        options.connect()
    }

    /// Closes it, and tells the database so.
    fn close(self) -> impl Future<Output = Result<(), Error>> + Send + 'static;

    /// Asks the database for a sign of life.
    fn ping(&mut self) -> impl Future<Output = Result<(), Error>> + Send + '_;

    /// Begins a transaction, or a savepoint in the one there is.
    fn begin(&mut self) -> impl Future<Output = Result<Self::Transaction<'_>, Error>> + Send + '_;
}

impl Connection for PgConnection {
    type Options = PgConnectOptions;
    type Transaction<'c> = Transaction<'c, Postgres>;

    async fn close(mut self) -> Result<(), Error> {
        let within = self.within.or(self.back_within);
        let is_given_up = self.is_given_up();
        let closing = async move {
            match self.held.take() {
                Some(Held::Own(connection)) => sqlx_driver::Connection::close(connection).await,
                Some(Held::Pooled(connection)) => connection.close().await,
                None => Ok(()),
            }
        };
        if is_given_up {
            // Dropped, which closes it: nobody would answer a goodbye.
            return Ok(());
        }
        match within {
            Some(within) => tokio::time::timeout(last_answer_wait(within), closing)
                .await
                .unwrap_or_else(|_| Err(crate::query_read_timeout())),
            None => closing.await,
        }
    }

    async fn ping(&mut self) -> Result<(), Error> {
        let mut ready = self.ready()?;
        if let Some(limit) = &mut ready.limit {
            // Nothing runs that PostgreSQL could be asked to stop.
            limit.server = None;
        }
        ready
            .ask(SqlStr::from_static("ping"), |connection| {
                sqlx_driver::Connection::ping(connection)
            })
            .await
    }

    async fn begin(&mut self) -> Result<Transaction<'_, Postgres>, Error> {
        Transaction::begin(Lent::Borrowed(self)).await
    }
}

/// How a connection is opened (sqlx's `ConnectOptions`).
pub trait ConnectOptions: Clone + Send + Sync + FromStr<Err = Error> + 'static {
    /// What they open.
    type Connection: Connection<Options = Self>;

    /// The options `url` stands for.
    fn from_url(url: &Url) -> Result<Self, Error>;

    /// A URL that stands for these options, as far as a URL can.
    fn to_url_lossy(&self) -> Url;

    /// Opens a connection.
    fn connect(&self) -> impl Future<Output = Result<Self::Connection, Error>> + Send + '_;

    /// Logs every statement at `level`.
    fn log_statements(self, level: LevelFilter) -> Self;

    /// Logs a statement that takes longer than `duration` at `level`.
    fn log_slow_statements(self, level: LevelFilter, duration: Duration) -> Self;

    /// Logs no statement.
    fn disable_statement_logging(self) -> Self {
        self.log_statements(LevelFilter::Off)
            .log_slow_statements(LevelFilter::Off, Duration::ZERO)
    }
}

impl ConnectOptions for PgConnectOptions {
    type Connection = PgConnection;

    fn from_url(url: &Url) -> Result<Self, Error> {
        sqlx_driver::ConnectOptions::from_url(url)
    }

    fn to_url_lossy(&self) -> Url {
        sqlx_driver::ConnectOptions::to_url_lossy(self)
    }

    async fn connect(&self) -> Result<PgConnection, Error> {
        sqlx_driver::ConnectOptions::connect(self)
            .await
            .map(PgConnection::from)
    }

    fn log_statements(self, level: LevelFilter) -> Self {
        sqlx_driver::ConnectOptions::log_statements(self, level)
    }

    fn log_slow_statements(self, level: LevelFilter, duration: Duration) -> Self {
        sqlx_driver::ConnectOptions::log_slow_statements(self, level, duration)
    }
}

#[cfg(feature = "mysql")]
mod mysql {
    use super::{ConnectOptions, Connection, Duration, Error, LevelFilter, Url};
    use crate::mysql_sign_in::sign_in;
    use sqlx_driver::mysql::{MySql, MySqlConnectOptions, MySqlConnection};

    impl Connection for MySqlConnection {
        type Options = MySqlConnectOptions;
        type Transaction<'c> = sqlx_driver::Transaction<'c, MySql>;

        async fn close(self) -> Result<(), Error> {
            sqlx_driver::Connection::close(self).await
        }

        async fn ping(&mut self) -> Result<(), Error> {
            sqlx_driver::Connection::ping(self).await
        }

        async fn begin(&mut self) -> Result<Self::Transaction<'_>, Error> {
            sqlx_driver::Connection::begin(self).await
        }
    }

    impl ConnectOptions for MySqlConnectOptions {
        type Connection = MySqlConnection;

        fn from_url(url: &Url) -> Result<Self, Error> {
            sqlx_driver::ConnectOptions::from_url(url)
        }

        fn to_url_lossy(&self) -> Url {
            sqlx_driver::ConnectOptions::to_url_lossy(self)
        }

        async fn connect(&self) -> Result<MySqlConnection, Error> {
            sign_in(self).await
        }

        fn log_statements(self, level: LevelFilter) -> Self {
            sqlx_driver::ConnectOptions::log_statements(self, level)
        }

        fn log_slow_statements(self, level: LevelFilter, duration: Duration) -> Self {
            sqlx_driver::ConnectOptions::log_slow_statements(self, level, duration)
        }
    }
}
