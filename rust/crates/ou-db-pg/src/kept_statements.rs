//! Which statements a connection keeps prepared.
//!
//! sqlx leaves the last 100 statements of a connection prepared, and PostgreSQL holds each of
//! them parsed and planned for as long as the connection lives. The lists that everybody opens
//! are fast for it: they are few statements, asked again and again. But one made of a long filter
//! is asked once, and would stay with its megabytes until PostgreSQL ran out of memory.

use crate::query::{CompiledSql, SqlParam};
use crate::service::bind_sqlx_params;
use sqlx::postgres::{PgArguments, PgQueryResult, PgRow};
use sqlx::query::Query;
use sqlx::{Acquire, AssertSqlSafe, PgConnection, PgPool, Postgres, Transaction};

/// The longest statement that stays prepared, in bytes.
const LONGEST_KEPT: usize = 8 * 1024;

/// The most tables that one that stays prepared reads. Each costs PostgreSQL some 50 KB, however
/// short it is asked for.
const MOST_READS_KEPT: usize = 8;

fn is_kept(sql: &str) -> bool {
    sql.len() <= LONGEST_KEPT && sql.matches("SELECT ").count() <= MOST_READS_KEPT
}

/// The statement `sql`, which this crate wrote: every identifier in it went through
/// `quote_ident`, and every value is one of `params`.
pub(crate) fn statement<'q>(
    sql: &'q str,
    params: &'q [SqlParam],
) -> Query<'q, Postgres, PgArguments> {
    bind_sqlx_params(sqlx::query(AssertSqlSafe(sql)), params).persistent(is_kept(sql))
}

/// The connection of a statement that is in no transaction. One that does not stay prepared gets
/// a transaction of its own: PostgreSQL holds the last such statement too, until the `COMMIT`
/// after it, and a pooler that lends its connections by transaction would prepare it on one
/// connection and run it on another.
pub(crate) enum ByItself<'c> {
    Kept(&'c mut PgConnection),
    Once(Transaction<'c, Postgres>),
}

impl<'c> ByItself<'c> {
    pub(crate) async fn begin(conn: &'c mut PgConnection, sql: &str) -> Result<Self, sqlx::Error> {
        if is_kept(sql) {
            return Ok(Self::Kept(conn));
        }
        Ok(Self::Once(Acquire::begin(conn).await?))
    }

    pub(crate) fn connection(&mut self) -> &mut PgConnection {
        match self {
            Self::Kept(conn) => conn,
            Self::Once(transaction) => transaction,
        }
    }

    /// Ends it with what the statement `answered`. After an error that is not PostgreSQL's own
    /// the connection is closed, and its transaction with it.
    pub(crate) async fn end<T>(self, answered: Result<T, sqlx::Error>) -> Result<T, sqlx::Error> {
        if let Self::Once(transaction) = self {
            match &answered {
                Ok(_) => transaction.commit().await?,
                Err(sqlx::Error::Database(_)) => transaction.rollback().await?,
                Err(_) => {}
            }
        }
        answered
    }
}

/// The rows that `sql` answers on `conn`, which is in no transaction.
pub(crate) async fn fetch_by_itself(
    conn: &mut PgConnection,
    sql: &str,
    params: &[SqlParam],
) -> Result<Vec<PgRow>, sqlx::Error> {
    let mut by_itself = ByItself::begin(conn, sql).await?;
    let rows = statement(sql, params)
        .fetch_all(by_itself.connection())
        .await;
    by_itself.end(rows).await
}

/// What `sql` did on `conn`, which is in no transaction.
pub(crate) async fn execute_by_itself(
    conn: &mut PgConnection,
    sql: &str,
    params: &[SqlParam],
) -> Result<PgQueryResult, sqlx::Error> {
    let mut by_itself = ByItself::begin(conn, sql).await?;
    let done = statement(sql, params).execute(by_itself.connection()).await;
    by_itself.end(done).await
}

/// The rows that `compiled`, a statement of this crate's query compiler, answers.
///
/// # Errors
///
/// When PostgreSQL cannot be reached or refuses it.
pub async fn fetch_compiled(
    pool: &PgPool,
    compiled: &CompiledSql,
) -> Result<Vec<PgRow>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    fetch_by_itself(&mut conn, &compiled.sql, &compiled.params).await
}
