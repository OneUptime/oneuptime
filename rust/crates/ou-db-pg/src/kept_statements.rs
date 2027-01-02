//! Which statements a connection keeps prepared.
//!
//! sqlx leaves the last 100 statements of a connection prepared, and PostgreSQL holds each of
//! them parsed and planned for as long as the connection lives. The lists that everybody opens
//! are fast for it: they are few statements, asked again and again. But one made of a long filter
//! is asked once, and would stay with its megabytes until PostgreSQL ran out of memory.
//!
//! From the sixth time on PostgreSQL may also take the plan of any values for a statement that
//! stays prepared, where a project is as large as the average and a list ten values long. Where
//! the two plans differ most, a statement is planned for its values each time, in under a
//! millisecond.

use crate::query::{CompiledSql, SqlParam};
use crate::service::bind_sqlx_params;
use sqlx::postgres::{PgArguments, PgQueryResult, PgRow};
use sqlx::query::Query;
use sqlx::{Acquire, AssertSqlSafe, PgConnection, PgPool, Postgres, Transaction};

/// The longest statement that stays prepared, in bytes.
const LONGEST_KEPT: usize = 8 * 1024;

/// The most tables that one that stays prepared reads. Each costs PostgreSQL some 50 KB, however
/// short it is asked for.
pub(crate) const MOST_READS_KEPT: usize = 8;

/// The longest list of a statement that stays prepared, where each row is compared with it.
const LONGEST_LIST_KEPT: usize = 32;

fn is_kept(sql: &str, params: &[SqlParam]) -> bool {
    sql.len() <= LONGEST_KEPT
        && sql.matches("SELECT ").count() <= MOST_READS_KEPT
        && names_each_value(sql, params.len())
        && !depends_on_its_values(sql, params)
}

/// Whether `sql` names each of the `count` values that come with it. A connection finds a
/// statement that it keeps by its text alone, and it then takes as many values as it first came
/// with. So of two that read the same, one that brought a value more would have every later one
/// refused, whoever asks.
fn names_each_value(sql: &str, count: usize) -> bool {
    let mut named = vec![false; count];
    for after in sql.split('$').skip(1) {
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let number = after.get(..digits).and_then(|digits| digits.parse().ok());
        let place = number.and_then(|number: usize| number.checked_sub(1));
        if let Some(named) = place.and_then(|place| named.get_mut(place)) {
            *named = true;
        }
    }
    named.into_iter().all(|named| named)
}

/// Whether `sql` is slow by the plan of any values. What waits for a `CASE` is asked of one row
/// after the other: PostgreSQL has to know how many those are where it looks something up of each,
/// such as its labels, and has to know a long list where it compares each with that.
fn depends_on_its_values(sql: &str, params: &[SqlParam]) -> bool {
    let is_long = |param: &SqlParam| match param {
        SqlParam::TextArray(values) => values.len() > LONGEST_LIST_KEPT,
        SqlParam::JsonArray(values) => values.len() > LONGEST_LIST_KEPT,
        SqlParam::UuidArray(ids) => ids.len() > LONGEST_LIST_KEPT,
        _ => false,
    };
    let mut cases = sql.split("CASE WHEN ").skip(1).peekable();
    let has_long_list = cases.peek().is_some() && params.iter().any(is_long);
    has_long_list
        || cases.any(|case| {
            let asked_first = case.split(" THEN ").next().unwrap_or_default();
            asked_first.contains("EXISTS (SELECT ")
        })
}

/// The statement `sql`, which this crate wrote: every identifier in it went through
/// `quote_ident`, and every value is one of `params`.
pub(crate) fn statement<'q>(
    sql: &'q str,
    params: &'q [SqlParam],
) -> Query<'q, Postgres, PgArguments> {
    bind_sqlx_params(sqlx::query(AssertSqlSafe(sql)), params).persistent(is_kept(sql, params))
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
    pub(crate) async fn begin(
        conn: &'c mut PgConnection,
        sql: &str,
        params: &[SqlParam],
    ) -> Result<Self, sqlx::Error> {
        if is_kept(sql, params) {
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
    let mut by_itself = ByItself::begin(conn, sql, params).await?;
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
    let mut by_itself = ByItself::begin(conn, sql, params).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_statement_is_kept_only_if_it_names_each_of_its_values() {
        let values = |count: i64| (0..count).map(SqlParam::I64).collect::<Vec<_>>();
        for (sql, count, kept) in [
            ("SELECT 1 WHERE TRUE", 0, true),
            ("SELECT 1 WHERE a = $1 AND b = ANY($2::uuid[])", 2, true),
            ("SELECT 1 WHERE a = $2 OR b = $1 OR c = $2", 2, true),
            // One that is not named: the last, one between, and one whose number starts another.
            ("SELECT 1 WHERE a = $1 AND TRUE", 2, false),
            ("SELECT 1 WHERE a = $1 AND c = $3", 3, false),
            ("SELECT 1 WHERE a = $10", 1, false),
        ] {
            assert_eq!(is_kept(sql, &values(count)), kept, "{sql}");
        }
    }
}
