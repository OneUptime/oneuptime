//! A read-only session to one PostgreSQL or MySQL database: one statement at a time, each in
//! a read-only transaction of its own, rolled back, with a statement and a lock time limit
//! (Node's `PostgresReadOnlySession` and `MySqlReadOnlySession` of the agent's
//! `DataObservabilityReader.ts`, and the workers' `PostgresCatalog` and `MySqlCatalog` of
//! `TableHealthCollector.ts`, at `9d77202ce4e`). Nothing a statement runs can write.
//!
//! - PostgreSQL: `BEGIN READ ONLY`, `SET LOCAL statement_timeout` and `lock_timeout`, the
//!   statement, `ROLLBACK`; the session itself is read-only too.
//! - MySQL and MariaDB: a read-only session with `lock_wait_timeout` and `MAX_EXECUTION_TIME`
//!   (MariaDB's `max_statement_time`), and each statement in `START TRANSACTION READ ONLY` ...
//!   `ROLLBACK`.

use crate::rows::{Cell, Row};
use crate::work::DatabaseAgentEngine;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlRow};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow, PgValueFormat};
use sqlx::{
    AssertSqlSafe, Column, ConnectOptions, Connection, Executor, Row as _, TypeInfo, ValueRef,
};
use std::time::Duration;

/// How long a connection may take to open.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one statement may run.
pub const STATEMENT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one statement may wait for a lock.
pub const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
/// The name a session gives itself where the engine keeps one.
pub const APPLICATION_NAME: &str = "OneUptime Data Observability";

/// Why a statement, or the session, failed: the database's own words, or the socket's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SessionError(pub String);

impl From<sqlx::Error> for SessionError {
    fn from(error: sqlx::Error) -> Self {
        match error {
            sqlx::Error::Database(error) => SessionError(error.message().to_string()),
            other => SessionError(other.to_string()),
        }
    }
}

/// A value a statement is given for a placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Param {
    /// A whole number: a limit.
    Int(i64),
    /// A text: a value a check compares with.
    Text(String),
}

enum Connected {
    Postgres(PgConnection),
    Mysql(MySqlConnection),
}

/// One connection, every statement read-only. A statement that runs past its limit takes the
/// connection with it: what follows fails, saying so.
pub struct ReadOnlySession {
    engine: DatabaseAgentEngine,
    connection: Option<Connected>,
}

impl std::fmt::Debug for ReadOnlySession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadOnlySession")
            .field("engine", &self.engine)
            .field("is_open", &self.connection.is_some())
            .finish()
    }
}

async fn within<T>(
    limit: Duration,
    what: &str,
    work: impl std::future::Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, SessionError> {
    match tokio::time::timeout(limit, work).await {
        Ok(result) => result.map_err(SessionError::from),
        Err(_) => Err(SessionError(format!("{what} timed out."))),
    }
}

fn whole_milliseconds(duration: Duration) -> u128 {
    duration.as_millis().max(1000)
}

fn whole_seconds(duration: Duration) -> u64 {
    duration.as_secs().max(1)
}

impl ReadOnlySession {
    /// Opens a read-only session to a PostgreSQL database.
    pub async fn open_postgres(options: PgConnectOptions) -> Result<Self, SessionError> {
        let options = options
            .application_name(APPLICATION_NAME)
            .statement_cache_capacity(0);
        let mut connection = within(CONNECT_TIMEOUT, "Connecting", options.connect()).await?;
        if let Err(error) = within(
            STATEMENT_TIMEOUT,
            "Setting up the session",
            connection.execute(sqlx::raw_sql(
                "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY",
            )),
        )
        .await
        {
            let _ = connection.close().await;
            return Err(error);
        }
        Ok(Self {
            engine: DatabaseAgentEngine::Postgresql,
            connection: Some(Connected::Postgres(connection)),
        })
    }

    /// Opens a read-only session to a MySQL or MariaDB database (or server).
    pub async fn open_mysql(options: MySqlConnectOptions) -> Result<Self, SessionError> {
        let options = options.statement_cache_capacity(0);
        let mut connection = within(CONNECT_TIMEOUT, "Connecting", options.connect()).await?;
        let setup = async {
            connection
                .execute(sqlx::raw_sql("SET SESSION TRANSACTION READ ONLY"))
                .await?;
            connection
                .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                    "SET SESSION lock_wait_timeout = {}",
                    whole_seconds(LOCK_TIMEOUT)
                ))))
                .await?;
            if connection
                .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                    "SET SESSION MAX_EXECUTION_TIME = {}",
                    STATEMENT_TIMEOUT.as_millis()
                ))))
                .await
                .is_err()
            {
                // MariaDB names it max_statement_time, in seconds.
                connection
                    .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                        "SET SESSION max_statement_time = {}",
                        whole_seconds(STATEMENT_TIMEOUT)
                    ))))
                    .await?;
            }
            // MySQL 8 serves cached row counts and UPDATE_TIME for up to a day otherwise;
            // MySQL 5.7 and MariaDB read them live already.
            let _ = connection
                .execute(sqlx::raw_sql(
                    "SET SESSION information_schema_stats_expiry = 0",
                ))
                .await;
            Ok::<(), sqlx::Error>(())
        };
        if let Err(error) = within(STATEMENT_TIMEOUT, "Setting up the session", setup).await {
            let _ = connection.close().await;
            return Err(error);
        }
        Ok(Self {
            engine: DatabaseAgentEngine::Mysql,
            connection: Some(Connected::Mysql(connection)),
        })
    }

    /// The engine the session reads.
    pub fn engine(&self) -> DatabaseAgentEngine {
        self.engine
    }

    /// The rows of one statement, run in a read-only transaction of its own.
    pub async fn rows(&mut self, sql: &str, params: &[Param]) -> Result<Vec<Row>, SessionError> {
        let Some(connected) = self.connection.as_mut() else {
            return Err(SessionError(
                "The connection was closed after a statement ran past its time limit.".to_string(),
            ));
        };
        // The database stops a statement at its limit; the client waits a little longer.
        let limit = STATEMENT_TIMEOUT + Duration::from_secs(5);
        let result = match connected {
            Connected::Postgres(connection) => {
                tokio::time::timeout(limit, postgres_rows(connection, sql, params)).await
            }
            Connected::Mysql(connection) => {
                tokio::time::timeout(limit, mysql_rows(connection, sql, params)).await
            }
        };
        match result {
            Ok(rows) => rows,
            Err(_) => {
                self.connection = None;
                Err(SessionError(format!(
                    "The statement ran past {} seconds.",
                    limit.as_secs()
                )))
            }
        }
    }

    /// Closes the session.
    pub async fn close(mut self) {
        match self.connection.take() {
            Some(Connected::Postgres(connection)) => {
                let _ = connection.close().await;
            }
            Some(Connected::Mysql(connection)) => {
                let _ = connection.close().await;
            }
            None => {}
        }
    }
}

async fn postgres_rows(
    connection: &mut PgConnection,
    sql: &str,
    params: &[Param],
) -> Result<Vec<Row>, SessionError> {
    connection.execute(sqlx::raw_sql("BEGIN READ ONLY")).await?;
    let read = async {
        connection
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "SET LOCAL statement_timeout = {}",
                whole_milliseconds(STATEMENT_TIMEOUT)
            ))))
            .await?;
        connection
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "SET LOCAL lock_timeout = {}",
                whole_milliseconds(LOCK_TIMEOUT)
            ))))
            .await?;
        let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
        for param in params {
            query = match param {
                Param::Int(value) => query.bind(*value),
                Param::Text(value) => query.bind(value.clone()),
            };
        }
        query.fetch_all(&mut *connection).await
    }
    .await;
    // The connection is gone when this fails: nothing to roll back.
    let _ = connection.execute(sqlx::raw_sql("ROLLBACK")).await;
    Ok(read?.iter().map(pg_row_to_agent_row).collect())
}

async fn mysql_rows(
    connection: &mut MySqlConnection,
    sql: &str,
    params: &[Param],
) -> Result<Vec<Row>, SessionError> {
    connection
        .execute(sqlx::raw_sql("START TRANSACTION READ ONLY"))
        .await?;
    let read = if params.is_empty() {
        sqlx::raw_sql(AssertSqlSafe(sql.to_string()))
            .fetch_all(&mut *connection)
            .await
    } else {
        let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
        for param in params {
            query = match param {
                Param::Int(value) => query.bind(*value),
                Param::Text(value) => query.bind(value.clone()),
            };
        }
        query.fetch_all(&mut *connection).await
    };
    let _ = connection.execute(sqlx::raw_sql("ROLLBACK")).await;
    Ok(read?.iter().map(mysql_row).collect())
}

/// Converts a `sqlx` PostgreSQL wire row into a Database Agent [`Row`].
pub fn pg_row_to_agent_row(row: &PgRow) -> Row {
    Row {
        cells: row
            .columns()
            .iter()
            .enumerate()
            .map(|(index, column)| {
                (
                    column.name().to_string(),
                    pg_cell(row, index, column.type_info().name()),
                )
            })
            .collect(),
    }
}

/// A cell as node-postgres read it: numbers as numbers (a bigint and a numeric as their text,
/// which every reading takes as a number), times as times, the rest as text.
pub fn pg_cell(row: &PgRow, index: usize, type_name: &str) -> Cell {
    let Ok(raw) = row.try_get_raw(index) else {
        return Cell::Null;
    };
    if raw.is_null() {
        return Cell::Null;
    }
    let is_text = raw.format() == PgValueFormat::Text;
    let text = || raw.as_str().ok().map(str::to_string);
    let bytes = || raw.as_bytes().ok();
    match type_name {
        "BOOL" => row.try_get::<bool, _>(index).map_or(Cell::Null, Cell::Bool),
        "INT2" => row
            .try_get::<i16, _>(index)
            .map_or(Cell::Null, |v| Cell::Int(i64::from(v))),
        "INT4" => row
            .try_get::<i32, _>(index)
            .map_or(Cell::Null, |v| Cell::Int(i64::from(v))),
        "INT8" => row.try_get::<i64, _>(index).map_or(Cell::Null, Cell::Int),
        "OID" => bytes()
            .filter(|_| !is_text)
            .and_then(|b| Some(u32::from_be_bytes(b.try_into().ok()?)))
            .map(|oid| Cell::Int(i64::from(oid)))
            .or_else(|| text().and_then(|t| t.parse().ok()).map(Cell::Int))
            .unwrap_or(Cell::Null),
        "FLOAT4" => row
            .try_get::<f32, _>(index)
            .map_or(Cell::Null, |v| Cell::Float(f64::from(v))),
        "FLOAT8" => row.try_get::<f64, _>(index).map_or(Cell::Null, Cell::Float),
        "NUMERIC" => if is_text {
            text()
        } else {
            bytes().and_then(pg_numeric_text)
        }
        .map_or(Cell::Null, Cell::Decimal),
        "TIMESTAMPTZ" => row
            .try_get::<DateTime<Utc>, _>(index)
            .map_or(Cell::Null, Cell::Time),
        "TIMESTAMP" => row
            .try_get::<NaiveDateTime, _>(index)
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        "DATE" => row
            .try_get::<NaiveDate, _>(index)
            .ok()
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        _ => match bytes() {
            Some(bytes) => match std::str::from_utf8(bytes) {
                Ok(text) => Cell::Text(text.to_string()),
                Err(_) => Cell::Bytes(bytes.to_vec()),
            },
            None => Cell::Null,
        },
    }
}

/// A binary NUMERIC as PostgreSQL prints it: a header of digit count, weight of the first
/// digit, sign and display scale, then base-10000 digits.
pub fn pg_numeric_text(bytes: &[u8]) -> Option<String> {
    let word = |at: usize| Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let (count, weight, sign, scale) = (word(0)?, word(2)? as i16, word(4)?, word(6)?);
    match sign {
        0xC000 => return Some("NaN".to_string()),
        0xD000 => return Some("Infinity".to_string()),
        0xF000 => return Some("-Infinity".to_string()),
        _ => {}
    }
    let digits = (0..usize::from(count))
        .map(|i| word(8 + 2 * i))
        .collect::<Option<Vec<u16>>>()?;
    let digit = |position: i32| {
        usize::try_from(position)
            .ok()
            .and_then(|position| digits.get(position))
            .copied()
            .unwrap_or(0)
    };
    let mut text = String::from(if sign == 0x4000 { "-" } else { "" });
    let units = i32::from(weight);
    let first = units.min(0);
    text.push_str(&digit(first).to_string());
    for position in first + 1..=units {
        text.push_str(&format!("{:04}", digit(position)));
    }
    if scale > 0 {
        let mut fraction = String::new();
        let mut position = units + 1;
        while fraction.len() < usize::from(scale) {
            fraction.push_str(&format!("{:04}", digit(position)));
            position += 1;
        }
        fraction.truncate(usize::from(scale));
        text.push('.');
        text.push_str(&fraction);
    }
    Some(text)
}

fn mysql_row(row: &MySqlRow) -> Row {
    Row {
        cells: row
            .columns()
            .iter()
            .enumerate()
            .map(|(index, column)| {
                (
                    column.name().to_string(),
                    mysql_cell(row, index, column.type_info().name()),
                )
            })
            .collect(),
    }
}

/// A cell as mysql2 read it with `supportBigNumbers` and `bigNumberStrings`: numbers as
/// numbers (big ones and decimals as text, which every reading takes as a number), dates as
/// their text read as UTC (`dateStrings`), the rest as text.
fn mysql_cell(row: &MySqlRow, index: usize, type_name: &str) -> Cell {
    let Ok(raw) = row.try_get_raw(index) else {
        return Cell::Null;
    };
    if raw.is_null() {
        return Cell::Null;
    }
    let unsigned = type_name.ends_with("UNSIGNED");
    match type_name.split(' ').next().unwrap_or_default() {
        "BOOLEAN" | "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "YEAR" => {
            if unsigned {
                row.try_get_unchecked::<u64, _>(index)
                    .map_or(Cell::Null, |value| match i64::try_from(value) {
                        Ok(value) => Cell::Int(value),
                        Err(_) => Cell::UInt(value),
                    })
            } else {
                row.try_get_unchecked::<i64, _>(index)
                    .map_or(Cell::Null, Cell::Int)
            }
        }
        "FLOAT" => row
            .try_get_unchecked::<f32, _>(index)
            .map_or(Cell::Null, |v| Cell::Float(f64::from(v))),
        "DOUBLE" => row
            .try_get_unchecked::<f64, _>(index)
            .map_or(Cell::Null, Cell::Float),
        "DECIMAL" => row
            .try_get_unchecked::<String, _>(index)
            .map_or(Cell::Null, Cell::Decimal),
        "DATETIME" | "TIMESTAMP" => row
            .try_get_unchecked::<NaiveDateTime, _>(index)
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        "DATE" => row
            .try_get_unchecked::<NaiveDate, _>(index)
            .ok()
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        _ => match row.try_get_unchecked::<Vec<u8>, _>(index) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => Cell::Text(text),
                Err(error) => Cell::Bytes(error.into_bytes()),
            },
            Err(_) => Cell::Null,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numerics_read_as_postgresql_prints_them() {
        // 123.4500: two digits (123, 4500), weight 0, positive, scale 4.
        let bytes = [0, 2, 0, 0, 0, 0, 0, 4, 0, 123, 0x11, 0x94];
        assert_eq!(pg_numeric_text(&bytes).as_deref(), Some("123.4500"));
        // 0.25: one digit (2500) at weight -1, scale 2.
        let quarter = [0, 1, 0xff, 0xff, 0, 0, 0, 2, 0x09, 0xc4];
        assert_eq!(pg_numeric_text(&quarter).as_deref(), Some("0.25"));
        assert_eq!(
            pg_numeric_text(&[0, 0, 0, 0, 0xc0, 0, 0, 0]).as_deref(),
            Some("NaN")
        );
    }
}
