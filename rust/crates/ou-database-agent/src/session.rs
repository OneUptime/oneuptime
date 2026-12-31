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
//!   `ROLLBACK`, once the server has taken it for one statement ([`one_mysql_statement`]).
//!
//! A person's query counts hours and days as the database's own client does with this login: a
//! session has the time zone and the other settings that the database gives it. Its values may be
//! of any type, so PostgreSQL is asked for them as text (`one_postgres_statement`).

use crate::check_types::is_query_check_type;
use crate::rows::{js_date_parse, readable_text, Cell, Row};
use crate::work::DatabaseAgentEngine;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlRow, MySqlSslMode};
use sqlx::postgres::types::PgTimeTz;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow, PgValueFormat};
use sqlx::{
    AssertSqlSafe, Column, ConnectOptions, Connection, Executor, RawSql, Row as _, SqlSafeStr,
    Statement, TypeInfo, ValueRef,
};
use std::net::IpAddr;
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

/// Who wrote a statement. On MySQL and MariaDB OneUptime's own run in UTC, which its times are
/// read as. A person's runs in the time zone the server gives this login, and its times are what
/// the server writes. On PostgreSQL every value of a person's is read from its text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Author {
    OneUptime,
    Person,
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

async fn within<T, E: Into<SessionError>>(
    limit: Duration,
    what: &str,
    work: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, SessionError> {
    match tokio::time::timeout(limit, work).await {
        Ok(result) => result.map_err(Into::into),
        Err(_) => Err(SessionError(format!("{what} timed out."))),
    }
}

/// Whether a database answered at the address, though not with a session.
fn has_answered(error: &sqlx::Error) -> bool {
    use std::io::ErrorKind::{
        AddrNotAvailable, ConnectionRefused, HostUnreachable, NetworkDown, NetworkUnreachable,
        TimedOut,
    };
    let sqlx::Error::Io(error) = error else {
        return true;
    };
    !matches!(
        error.kind(),
        AddrNotAvailable
            | ConnectionRefused
            | HostUnreachable
            | NetworkDown
            | NetworkUnreachable
            | TimedOut
    )
}

fn whole_milliseconds(duration: Duration) -> u128 {
    duration.as_millis().max(1000)
}

fn whole_seconds(duration: Duration) -> u64 {
    duration.as_secs().max(1)
}

/// Connects to a MySQL or MariaDB server, as MySQL's own clients do: the session has the time
/// zone and the SQL mode the server gives this login, and a server whose TLS cannot be used is
/// reached without it where nobody asked for TLS.
pub async fn connect_mysql(options: &MySqlConnectOptions) -> Result<MySqlConnection, sqlx::Error> {
    // The driver would set UTC, and that `||` joins texts.
    let options = options
        .clone()
        .timezone(None)
        .pipes_as_concat(false)
        .no_engine_substitution(false);
    match options.connect().await {
        Err(sqlx::Error::Tls(_)) if matches!(options.get_ssl_mode(), MySqlSslMode::Preferred) => {
            options.ssl_mode(MySqlSslMode::Disabled).connect().await
        }
        connected => connected,
    }
}

/// The words that begin a statement which gives rows.
const READS: [&str; 8] = [
    "SELECT", "WITH", "VALUES", "TABLE", "SHOW", "EXPLAIN", "DESCRIBE", "DESC",
];

const NO_ROWS_REFUSAL: &str = "The database does not say that this query gives rows. Begin the \
     query with the word that reads, such as SELECT or SHOW, and put a comment after that word.";

/// `sql`, to run on MySQL or MariaDB once the server itself has taken it for one statement.
///
/// The driver lets a server take several statements in one text. Of a text to prepare a server
/// takes one alone, so it reads `sql` that way first. What runs then is the text and not what was
/// prepared: its values read as the server prints them (a FLOAT as 3.14159), and a statement that
/// MySQL does not prepare, like SHOW WARNINGS, runs as well.
pub async fn one_mysql_statement(
    connection: &mut MySqlConnection,
    sql: &str,
) -> Result<RawSql, sqlx::Error> {
    // However a server reads it, a text whose only semicolon is at its end is one statement.
    let is_one = !sql
        .trim_end_matches(|c: char| c == ';' || c.is_ascii_whitespace())
        .contains(';');
    let begins_as_a_read = || {
        let sql = sql.trim_ascii_start();
        let word = sql.split(|c: char| !c.is_ascii_alphabetic()).next();
        READS
            .iter()
            .any(|read| word.is_some_and(|word| word.eq_ignore_ascii_case(read)))
    };
    let text = AssertSqlSafe(sql).into_sql_str();
    match connection.prepare(text.clone()).await {
        Ok(statement) if !statement.columns().is_empty() => {}
        // MySQL names no columns for SHOW and EXPLAIN. MariaDB names none for a block of
        // statements, which it takes for one.
        Ok(_) if is_one || begins_as_a_read() => {}
        Ok(_) => return Err(sqlx::Error::InvalidArgument(NO_ROWS_REFUSAL.to_string())),
        // The server does not prepare it, or says once more what is wrong with it.
        Err(sqlx::Error::Database(_)) if is_one => {}
        Err(error) => return Err(error),
    }
    Ok(sqlx::raw_sql(text))
}

/// `sql`, to run on PostgreSQL once the server itself has taken it for one statement.
///
/// A prepared statement is answered in a binary form of each type, of which the driver knows a
/// few. A plain query is answered in text, whatever the type, but it may hold several statements.
/// Of a text to prepare a server takes one alone, so it reads `sql` that way first.
async fn one_postgres_statement(
    connection: &mut PgConnection,
    sql: &str,
) -> Result<RawSql, sqlx::Error> {
    let text = AssertSqlSafe(sql).into_sql_str();
    connection.prepare(text.clone()).await?;
    Ok(sqlx::raw_sql(text))
}

impl ReadOnlySession {
    /// Opens a read-only session to a PostgreSQL database, at the first of `approved` that
    /// answers where the caller looked up its host and may connect to those addresses alone.
    /// `explain` says why one that cannot be reached was not.
    pub async fn open_postgres(
        options: PgConnectOptions,
        approved: Option<&[IpAddr]>,
        explain: impl Fn(sqlx::Error) -> SessionError,
    ) -> Result<Self, SessionError> {
        let options = options
            .application_name(APPLICATION_NAME)
            .statement_cache_capacity(0);
        let connecting = async {
            let connected = match approved {
                Some(approved) => ou_postgres_relay::connect_at(&options, approved).await,
                None => ou_postgres_relay::connect(&options).await,
            };
            connected.map_err(explain)
        };
        let mut connection = within(CONNECT_TIMEOUT, "Connecting", connecting).await?;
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

    /// The same to a MySQL or MariaDB database (or server). Its driver does not tell when an
    /// address answers, so each has [`CONNECT_TIMEOUT`] to let the session in.
    pub async fn open_mysql(
        options: MySqlConnectOptions,
        approved: Option<&[IpAddr]>,
        explain: impl Fn(sqlx::Error) -> SessionError,
    ) -> Result<Self, SessionError> {
        if approved.is_some() && options.get_socket().is_some() {
            return Err(SessionError(
                "Unix socket paths cannot be used with IP-pinned MySQL connections.".to_string(),
            ));
        }
        let options = options.statement_cache_capacity(0);
        let ways = match approved {
            Some(approved) => approved
                .iter()
                .map(|address| options.clone().host(&address.to_string()))
                .collect(),
            None => vec![options],
        };
        let mut opened = None;
        // What the first address that answered said. Of the others nobody learns what is wrong.
        let mut refused = None;
        let mut failed = SessionError("No database address to connect to.".to_string());
        for options in &ways {
            let connecting = async { Ok::<_, SessionError>(connect_mysql(options).await) };
            match within(CONNECT_TIMEOUT, "Connecting", connecting).await {
                Ok(Ok(connection)) => {
                    opened = Some(connection);
                    break;
                }
                Ok(Err(error)) if has_answered(&error) => {
                    refused.get_or_insert_with(|| explain(error));
                }
                Ok(Err(error)) => failed = explain(error),
                Err(timed_out) => failed = timed_out,
            }
        }
        let Some(mut connection) = opened else {
            return Err(refused.unwrap_or(failed));
        };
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
            // A TIMESTAMP reads as the time of the session's zone, and says nothing of it.
            connection
                .execute(sqlx::raw_sql(
                    "SET @oneuptime_time_zone = @@session.time_zone, time_zone = '+00:00'",
                ))
                .await?;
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

    /// The rows of one statement of OneUptime's own, run in a read-only transaction of its own.
    pub async fn rows(&mut self, sql: &str, params: &[Param]) -> Result<Vec<Row>, SessionError> {
        self.read(Author::OneUptime, sql, params).await
    }

    /// The rows of a check of this type. A query that a person wrote counts hours and days as the
    /// database's own client does with this login, and may give values of any type.
    pub async fn rows_of_check(
        &mut self,
        check_type: &str,
        sql: &str,
        params: &[Param],
    ) -> Result<Vec<Row>, SessionError> {
        let author = if is_query_check_type(check_type) {
            Author::Person
        } else {
            Author::OneUptime
        };
        self.read(author, sql, params).await
    }

    async fn read(
        &mut self,
        author: Author,
        sql: &str,
        params: &[Param],
    ) -> Result<Vec<Row>, SessionError> {
        let Some(connected) = self.connection.as_mut() else {
            return Err(SessionError(
                "The connection was closed after a statement ran past its time limit.".to_string(),
            ));
        };
        // The database stops a statement at its limit; the client waits a little longer.
        let limit = STATEMENT_TIMEOUT + Duration::from_secs(5);
        let result = match connected {
            Connected::Postgres(connection) => {
                tokio::time::timeout(limit, postgres_rows(connection, author, sql, params)).await
            }
            Connected::Mysql(connection) => {
                tokio::time::timeout(limit, mysql_rows(connection, author, sql, params)).await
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
    author: Author,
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
        if author == Author::Person && params.is_empty() {
            let statement = one_postgres_statement(connection, sql).await?;
            return statement.fetch_all(&mut *connection).await;
        }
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
    author: Author,
    sql: &str,
    params: &[Param],
) -> Result<Vec<Row>, SessionError> {
    if author == Author::Person {
        connection
            .execute(sqlx::raw_sql("SET time_zone = @oneuptime_time_zone"))
            .await?;
    }
    connection
        .execute(sqlx::raw_sql("START TRANSACTION READ ONLY"))
        .await?;
    let read = async {
        if params.is_empty() {
            let statement = one_mysql_statement(connection, sql).await?;
            return statement.fetch_all(&mut *connection).await;
        }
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
    let _ = connection.execute(sqlx::raw_sql("ROLLBACK")).await;
    if author == Author::Person {
        let in_utc = connection
            .execute(sqlx::raw_sql("SET time_zone = '+00:00'"))
            .await;
        if read.is_ok() {
            in_utc?;
        }
    }
    Ok(read?.iter().map(|row| mysql_row(row, author)).collect())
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
fn pg_cell(row: &PgRow, index: usize, type_name: &str) -> Cell {
    let Ok(raw) = row.try_get_raw(index) else {
        return Cell::Null;
    };
    if raw.is_null() {
        return Cell::Null;
    }
    if raw.format() == PgValueFormat::Text {
        return raw
            .as_str()
            .map_or(Cell::Null, |text| pg_text_cell(text, type_name));
    }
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
            .and_then(|b| Some(u32::from_be_bytes(b.try_into().ok()?)))
            .map_or(Cell::Null, |oid| Cell::Int(i64::from(oid))),
        "FLOAT4" => row
            .try_get::<f32, _>(index)
            .map_or(Cell::Null, |v| Cell::Float(as_written(v))),
        "FLOAT8" => row.try_get::<f64, _>(index).map_or(Cell::Null, Cell::Float),
        "NUMERIC" => bytes()
            .and_then(pg_numeric_text)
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
        "TIME" => row
            .try_get::<NaiveTime, _>(index)
            .map_or(Cell::Null, |time| Cell::Text(time.to_string())),
        "TIMETZ" => row
            .try_get::<PgTimeTz<NaiveTime, FixedOffset>, _>(index)
            .map_or(Cell::Null, |at| {
                Cell::Text(format!("{}{}", at.time, at.offset))
            }),
        _ => bytes().map_or(Cell::Null, |bytes| {
            let is_text = <str as sqlx::Type<sqlx::Postgres>>::compatible(&raw.type_info());
            text_or_bytes(bytes, is_text)
        }),
    }
}

/// The cell that [`pg_cell`] reads, from the text PostgreSQL wrote. A time in a style of the
/// login's own, or past what a calendar has (`infinity`), stays that text.
fn pg_text_cell(text: &str, type_name: &str) -> Cell {
    let written = || Cell::Text(text.to_string());
    match type_name {
        "BOOL" => Cell::Bool(text == "t"),
        "INT2" | "INT4" | "INT8" | "OID" => text.parse().ok().map_or_else(written, Cell::Int),
        "FLOAT4" | "FLOAT8" => text.parse().ok().map_or_else(written, Cell::Float),
        "NUMERIC" => Cell::Decimal(text.to_string()),
        "TIMESTAMPTZ" | "TIMESTAMP" | "DATE" => js_date_parse(text)
            .and_then(DateTime::from_timestamp_millis)
            .map_or_else(written, Cell::Time),
        _ => written(),
    }
}

/// Bytes as the text they are: in a column of text, and where a person can read them as one.
fn text_or_bytes(bytes: &[u8], is_text: bool) -> Cell {
    let text = if is_text {
        std::str::from_utf8(bytes).ok()
    } else {
        readable_text(bytes)
    };
    text.map_or_else(
        || Cell::Bytes(bytes.to_vec()),
        |text| Cell::Text(text.to_string()),
    )
}

/// A number of single precision as its database writes it: 0.1, and not 0.10000000149011612, the
/// number of double precision that it is.
fn as_written(value: f32) -> f64 {
    value.to_string().parse().unwrap_or(f64::from(value))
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

fn mysql_row(row: &MySqlRow, author: Author) -> Row {
    Row {
        cells: row
            .columns()
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let cell = match column.type_info().name() {
                    "DATE" | "DATETIME" | "TIMESTAMP" if author == Author::Person => row
                        .try_get_unchecked::<Option<String>, _>(index)
                        .ok()
                        .flatten()
                        .map_or(Cell::Null, Cell::Text),
                    type_name => mysql_cell(row, index, type_name),
                };
                (column.name().to_string(), cell)
            })
            .collect(),
    }
}

/// A cell as mysql2 read it with `supportBigNumbers` and `bigNumberStrings`: numbers as
/// numbers (big ones and decimals as text, which every reading takes as a number), dates as
/// their text read as UTC (`dateStrings`), the rest as text, but bytes that are none as bytes.
fn mysql_cell(row: &MySqlRow, index: usize, type_name: &str) -> Cell {
    let Ok(raw) = row.try_get_raw(index) else {
        return Cell::Null;
    };
    if raw.is_null() {
        return Cell::Null;
    }
    let unsigned = type_name.ends_with("UNSIGNED") || type_name == "BIT";
    match type_name.split(' ').next().unwrap_or_default() {
        "BOOLEAN" | "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "YEAR" | "BIT" => {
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
            .map_or(Cell::Null, |v| Cell::Float(as_written(v))),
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
            Ok(bytes) => {
                // The driver goes by the column's character set. Text is kept without one as well.
                let is_text = <str as sqlx::Type<sqlx::MySql>>::compatible(&raw.type_info());
                text_or_bytes(&bytes, is_text)
            }
            Err(_) => Cell::Null,
        },
    }
}

#[cfg(test)]
pub(crate) mod fake_mysql {
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    pub(crate) const MYSQL_TYPE_TINY: u8 = 0x01;
    pub(crate) const MYSQL_TYPE_LONG: u8 = 0x03;
    pub(crate) const MYSQL_TYPE_FLOAT: u8 = 0x04;
    pub(crate) const MYSQL_TYPE_DOUBLE: u8 = 0x05;
    pub(crate) const MYSQL_TYPE_LONGLONG: u8 = 0x08;
    pub(crate) const MYSQL_TYPE_DATE: u8 = 0x0a;
    pub(crate) const MYSQL_TYPE_DATETIME: u8 = 0x0c;
    pub(crate) const MYSQL_TYPE_BIT: u8 = 0x10;
    pub(crate) const MYSQL_TYPE_NEWDECIMAL: u8 = 0xf6;
    pub(crate) const MYSQL_TYPE_BLOB: u8 = 0xfc;
    pub(crate) const MYSQL_TYPE_VAR_STRING: u8 = 0xfd;
    pub(crate) const FLAG_UNSIGNED: u16 = 0x0020;

    #[derive(Debug, Clone)]
    pub(crate) struct FakeCol {
        pub(crate) name: String,
        pub(crate) col_type: u8,
        pub(crate) flags: u16,
        pub(crate) binary_charset: bool,
    }

    impl FakeCol {
        pub(crate) fn text(name: &str) -> Self {
            Self {
                name: name.to_string(),
                col_type: MYSQL_TYPE_VAR_STRING,
                flags: 0,
                binary_charset: false,
            }
        }

        pub(crate) fn typed(name: &str, col_type: u8, flags: u16, binary_charset: bool) -> Self {
            Self {
                name: name.to_string(),
                col_type,
                flags,
                binary_charset,
            }
        }
    }

    #[derive(Debug, Clone)]
    pub(crate) enum FakeVal {
        Null,
        Text(Vec<u8>),
        I64(i64),
        U64(u64),
        F32(f32),
        F64(f64),
        Date(u16, u8, u8),
        DateTime(u16, u8, u8, u8, u8, u8),
    }

    #[derive(Debug, Clone)]
    pub(crate) enum FakeReply {
        Ok,
        Err(u16, String),
        Rows {
            cols: Vec<FakeCol>,
            rows: Vec<Vec<FakeVal>>,
        },
    }

    type QueryHandler = Arc<dyn Fn(&str) -> FakeReply + Send + Sync>;

    pub(crate) async fn spawn(
        handler: impl Fn(&str) -> FakeReply + Send + Sync + 'static,
    ) -> Result<u16, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let handler: QueryHandler = Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let h = Arc::clone(&handler);
                tokio::spawn(async move {
                    let _ = serve_conn(stream, h).await;
                });
            }
        });
        Ok(port)
    }

    fn put_lenenc_int(buf: &mut Vec<u8>, n: usize) {
        if n < 251 {
            buf.push(n as u8);
        } else if n < 65536 {
            buf.push(0xfc);
            buf.extend_from_slice(&(n as u16).to_le_bytes());
        } else {
            buf.push(0xfd);
            let b = (n as u32).to_le_bytes();
            buf.extend_from_slice(&b[..3]);
        }
    }

    fn put_lenenc_bytes(buf: &mut Vec<u8>, data: &[u8]) {
        put_lenenc_int(buf, data.len());
        buf.extend_from_slice(data);
    }

    async fn write_pkt(
        stream: &mut TcpStream,
        seq: &mut u8,
        payload: &[u8],
    ) -> std::io::Result<()> {
        let len = payload.len();
        let header = [
            (len & 0xff) as u8,
            ((len >> 8) & 0xff) as u8,
            ((len >> 16) & 0xff) as u8,
            *seq,
        ];
        *seq = seq.wrapping_add(1);
        stream.write_all(&header).await?;
        stream.write_all(payload).await
    }

    async fn read_pkt(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).await?;
        let len =
            usize::from(header[0]) | (usize::from(header[1]) << 8) | (usize::from(header[2]) << 16);
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).await?;
        Ok((header[3], payload))
    }

    fn col_def_packet(col: &FakeCol) -> Vec<u8> {
        let mut p = Vec::new();
        put_lenenc_bytes(&mut p, b"def");
        put_lenenc_bytes(&mut p, b"");
        put_lenenc_bytes(&mut p, b"");
        put_lenenc_bytes(&mut p, b"");
        put_lenenc_bytes(&mut p, col.name.as_bytes());
        put_lenenc_bytes(&mut p, col.name.as_bytes());
        p.push(0x0c);
        let charset: u16 = if col.binary_charset { 63 } else { 45 };
        p.extend_from_slice(&charset.to_le_bytes());
        p.extend_from_slice(&255u32.to_le_bytes());
        p.push(col.col_type);
        p.extend_from_slice(&col.flags.to_le_bytes());
        p.push(0);
        p.extend_from_slice(&[0, 0]);
        p
    }

    fn ok_pkt() -> Vec<u8> {
        vec![0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00]
    }

    fn eof_ok_pkt() -> Vec<u8> {
        vec![0xfe, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00]
    }

    fn err_pkt(code: u16, msg: &str) -> Vec<u8> {
        let mut p = vec![0xff];
        p.extend_from_slice(&code.to_le_bytes());
        p.extend_from_slice(b"#42000");
        p.extend_from_slice(msg.as_bytes());
        p
    }

    fn encode_text_row(vals: &[FakeVal]) -> Vec<u8> {
        let mut p = Vec::new();
        for val in vals {
            match val {
                FakeVal::Null => p.push(0xfb),
                FakeVal::Text(b) => put_lenenc_bytes(&mut p, b),
                FakeVal::I64(n) => put_lenenc_bytes(&mut p, n.to_string().as_bytes()),
                FakeVal::U64(n) => put_lenenc_bytes(&mut p, n.to_string().as_bytes()),
                FakeVal::F32(n) => put_lenenc_bytes(&mut p, n.to_string().as_bytes()),
                FakeVal::F64(n) => put_lenenc_bytes(&mut p, n.to_string().as_bytes()),
                FakeVal::Date(y, m, d) => {
                    put_lenenc_bytes(&mut p, format!("{y:04}-{m:02}-{d:02}").as_bytes());
                }
                FakeVal::DateTime(y, m, d, h, mi, s) => {
                    put_lenenc_bytes(
                        &mut p,
                        format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}").as_bytes(),
                    );
                }
            }
        }
        p
    }

    fn encode_binary_row(cols: &[FakeCol], vals: &[FakeVal]) -> Vec<u8> {
        let mut p = vec![0x00];
        let bitmap_len = (cols.len() + 9) / 8;
        let mut bitmap = vec![0u8; bitmap_len];
        for (i, val) in vals.iter().enumerate() {
            if matches!(val, FakeVal::Null) {
                let bit = i + 2;
                bitmap[bit / 8] |= 1 << (bit % 8);
            }
        }
        p.extend_from_slice(&bitmap);
        for (col, val) in cols.iter().zip(vals.iter()) {
            match val {
                FakeVal::Null => {}
                FakeVal::Text(b) => put_lenenc_bytes(&mut p, b),
                FakeVal::I64(n) => match col.col_type {
                    MYSQL_TYPE_TINY => p.push(*n as i8 as u8),
                    MYSQL_TYPE_LONG => p.extend_from_slice(&(*n as i32).to_le_bytes()),
                    _ => p.extend_from_slice(&n.to_le_bytes()),
                },
                FakeVal::U64(n) => match col.col_type {
                    MYSQL_TYPE_TINY => p.push(*n as u8),
                    MYSQL_TYPE_LONG => p.extend_from_slice(&(*n as u32).to_le_bytes()),
                    _ => p.extend_from_slice(&n.to_le_bytes()),
                },
                FakeVal::F32(n) => p.extend_from_slice(&n.to_le_bytes()),
                FakeVal::F64(n) => p.extend_from_slice(&n.to_le_bytes()),
                FakeVal::Date(y, m, d) => {
                    p.push(4);
                    p.extend_from_slice(&y.to_le_bytes());
                    p.push(*m);
                    p.push(*d);
                }
                FakeVal::DateTime(y, m, d, h, mi, s) => {
                    p.push(7);
                    p.extend_from_slice(&y.to_le_bytes());
                    p.push(*m);
                    p.push(*d);
                    p.push(*h);
                    p.push(*mi);
                    p.push(*s);
                }
            }
        }
        p
    }

    async fn send_reply(
        stream: &mut TcpStream,
        seq: &mut u8,
        reply: FakeReply,
        binary: bool,
    ) -> std::io::Result<()> {
        match reply {
            FakeReply::Ok => write_pkt(stream, seq, &ok_pkt()).await,
            FakeReply::Err(code, msg) => write_pkt(stream, seq, &err_pkt(code, &msg)).await,
            FakeReply::Rows { cols, rows } => {
                let mut count_pkt = Vec::new();
                put_lenenc_int(&mut count_pkt, cols.len());
                write_pkt(stream, seq, &count_pkt).await?;
                for col in &cols {
                    write_pkt(stream, seq, &col_def_packet(col)).await?;
                }
                for row in &rows {
                    let encoded = if binary {
                        encode_binary_row(&cols, row)
                    } else {
                        encode_text_row(row)
                    };
                    write_pkt(stream, seq, &encoded).await?;
                }
                write_pkt(stream, seq, &eof_ok_pkt()).await
            }
        }
    }

    async fn serve_conn(mut stream: TcpStream, handler: QueryHandler) -> std::io::Result<()> {
        let mut hs = vec![0x0a];
        hs.extend_from_slice(b"8.0.36-fake\0");
        hs.extend_from_slice(&1u32.to_le_bytes());
        hs.extend_from_slice(b"12345678\0");
        // Lower capabilities: LONG_PASSWORD|FOUND_ROWS|LONG_FLAG|CONNECT_WITH_DB|PROTOCOL_41|TRANSACTIONS|SECURE_CONNECTION
        hs.extend_from_slice(&0xa20fu16.to_le_bytes());
        hs.push(45); // utf8mb4
        hs.extend_from_slice(&0x0002u16.to_le_bytes());
        // Upper capabilities: MULTI_RESULTS|PS_MULTI_RESULTS|PLUGIN_AUTH|DEPRECATE_EOF
        hs.extend_from_slice(&0x010eu16.to_le_bytes());
        hs.push(21);
        hs.extend_from_slice(&[0u8; 10]);
        hs.extend_from_slice(b"abcdefghijkl\0");
        hs.extend_from_slice(b"mysql_native_password\0");

        let mut seq = 0u8;
        write_pkt(&mut stream, &mut seq, &hs).await?;
        let (resp_seq, _) = read_pkt(&mut stream).await?;
        seq = resp_seq.wrapping_add(1);
        write_pkt(&mut stream, &mut seq, &ok_pkt()).await?;

        let mut stmts: HashMap<u32, String> = HashMap::new();
        let mut next_stmt_id = 1u32;

        loop {
            let Ok((cmd_seq, payload)) = read_pkt(&mut stream).await else {
                break;
            };
            if payload.is_empty() {
                break;
            }
            seq = cmd_seq.wrapping_add(1);
            match payload[0] {
                0x01 => break, // COM_QUIT
                0x03 => {
                    // COM_QUERY
                    let sql = String::from_utf8_lossy(&payload[1..]).into_owned();
                    let reply = handler(&sql);
                    send_reply(&mut stream, &mut seq, reply, false).await?;
                }
                0x16 => {
                    // COM_STMT_PREPARE: the columns of the statement's answer, or its error.
                    let sql = String::from_utf8_lossy(&payload[1..]).into_owned();
                    let cols = match handler(&sql) {
                        FakeReply::Rows { cols, .. } => cols,
                        FakeReply::Ok => Vec::new(),
                        error @ FakeReply::Err(..) => {
                            send_reply(&mut stream, &mut seq, error, true).await?;
                            continue;
                        }
                    };
                    let num_params = sql.bytes().filter(|&b| b == b'?').count() as u16;
                    let id = next_stmt_id;
                    next_stmt_id += 1;
                    stmts.insert(id, sql);
                    let mut ok = vec![0x00];
                    ok.extend_from_slice(&id.to_le_bytes());
                    ok.extend_from_slice(&(cols.len() as u16).to_le_bytes());
                    ok.extend_from_slice(&num_params.to_le_bytes());
                    ok.push(0x00);
                    ok.extend_from_slice(&0u16.to_le_bytes());
                    write_pkt(&mut stream, &mut seq, &ok).await?;
                    for _ in 0..num_params {
                        write_pkt(&mut stream, &mut seq, &col_def_packet(&FakeCol::text("?")))
                            .await?;
                    }
                    for col in &cols {
                        write_pkt(&mut stream, &mut seq, &col_def_packet(col)).await?;
                    }
                }
                0x17 => {
                    // COM_STMT_EXECUTE
                    if payload.len() >= 5 {
                        let id =
                            u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
                        let sql = stmts.get(&id).cloned().unwrap_or_default();
                        let reply = handler(&sql);
                        send_reply(&mut stream, &mut seq, reply, true).await?;
                    }
                }
                0x19 => {} // COM_STMT_CLOSE (no response)
                _ => {
                    write_pkt(&mut stream, &mut seq, &ok_pkt()).await?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::fake_mysql::*;
    use super::*;
    use crate::check_types::{CUSTOM_SQL, FAILING_ROWS, ROW_COUNT};
    use crate::rows::read_freshness_age;
    use crate::statements::{READ_AS_MYSQL, READ_AS_POSTGRESQL};
    use ou_testkit::{or_skip, TestMySqlDatabase, TestPgDatabase};
    use std::str::FromStr;
    use std::sync::{Arc, Mutex};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn numerics_read_as_postgresql_prints_them() {
        // 123.4500: two digits (123, 4500), weight 0, positive, scale 4.
        let bytes = [0, 2, 0, 0, 0, 0, 0, 4, 0, 123, 0x11, 0x94];
        assert_eq!(pg_numeric_text(&bytes).as_deref(), Some("123.4500"));
        // -10002.05: two digits (1, 2) at weight 1 + fraction, negative, scale 2.
        let big_neg = [0, 3, 0, 1, 0x40, 0, 0, 2, 0, 1, 0, 2, 0x01, 0xf4];
        assert_eq!(pg_numeric_text(&big_neg).as_deref(), Some("-10002.05"));
        // 0.25: one digit (2500) at weight -1, scale 2.
        let quarter = [0, 1, 0xff, 0xff, 0, 0, 0, 2, 0x09, 0xc4];
        assert_eq!(pg_numeric_text(&quarter).as_deref(), Some("0.25"));
        assert_eq!(
            pg_numeric_text(&[0, 0, 0, 0, 0xc0, 0, 0, 0]).as_deref(),
            Some("NaN")
        );
        assert_eq!(
            pg_numeric_text(&[0, 0, 0, 0, 0xd0, 0, 0, 0]).as_deref(),
            Some("Infinity")
        );
        assert_eq!(
            pg_numeric_text(&[0, 0, 0, 0, 0xf0, 0, 0, 0]).as_deref(),
            Some("-Infinity")
        );
        assert_eq!(pg_numeric_text(&[0, 1]), None);
    }

    #[tokio::test]
    async fn debug_timeout_closed_session_and_live_pg_cells_are_handled() -> TestResult {
        let mut closed = ReadOnlySession {
            engine: DatabaseAgentEngine::Postgresql,
            connection: None,
        };
        assert!(format!("{closed:?}").contains("is_open: false"));
        assert!(closed.rows("SELECT 1", &[]).await.is_err());
        closed.close().await;

        let timed_out = within(Duration::from_millis(10), "Slow step", async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Ok::<(), sqlx::Error>(())
        })
        .await;
        assert_eq!(
            timed_out.err().map(|e| e.0),
            Some("Slow step timed out.".to_string())
        );

        let Ok(pg_url) = std::env::var("OU_TEST_PG_URL") else {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
                return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into());
            }
            return Ok(());
        };
        let opts = PgConnectOptions::from_str(&pg_url)?;
        let mut session = ReadOnlySession::open_postgres(opts, None, SessionError::from).await?;
        assert_eq!(session.engine(), DatabaseAgentEngine::Postgresql);
        let rows = session
            .rows(
                "SELECT
                    true AS b,
                    12::int2 AS i2,
                    34::int4 AS i4,
                    56::int8 AS i8,
                    78::oid AS oid_col,
                    1.5::float4 AS f4,
                    2.5::float8 AS f8,
                    123.45::numeric AS num,
                    '2026-06-15 12:00:00+00'::timestamptz AS tz,
                    '2026-06-15 12:00:00'::timestamp AS ts,
                    '2026-06-15'::date AS d,
                    'hello'::text AS txt,
                    decode('fffe', 'hex') AS raw_bin,
                    NULL::text AS nil_col,
                    $1::int8 AS p_int,
                    $2::text AS p_txt",
                &[Param::Int(99), Param::Text("bound".to_string())],
            )
            .await?;
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r.get("b"), &Cell::Bool(true));
        assert_eq!(r.get("i2"), &Cell::Int(12));
        assert_eq!(r.get("i4"), &Cell::Int(34));
        assert_eq!(r.get("i8"), &Cell::Int(56));
        assert_eq!(r.get("oid_col"), &Cell::Int(78));
        assert_eq!(r.get("f4"), &Cell::Float(1.5));
        assert_eq!(r.get("f8"), &Cell::Float(2.5));
        assert_eq!(r.get("num"), &Cell::Decimal("123.45".to_string()));
        assert!(matches!(r.get("tz"), Cell::Time(_)));
        assert!(matches!(r.get("ts"), Cell::Time(_)));
        assert!(matches!(r.get("d"), Cell::Time(_)));
        assert_eq!(r.get("txt"), &Cell::Text("hello".to_string()));
        assert!(matches!(r.get("raw_bin"), Cell::Bytes(_)));
        assert_eq!(r.get("nil_col"), &Cell::Null);
        assert_eq!(r.get("p_int"), &Cell::Int(99));
        assert_eq!(r.get("p_txt"), &Cell::Text("bound".to_string()));
        session.close().await;

        // Simple-query text wire format (PgValueFormat::Text) for OID and NUMERIC.
        let mut raw_conn = PgConnectOptions::from_str(&pg_url)?.connect().await?;
        let text_rows = sqlx::raw_sql("SELECT 78::oid AS oid_col, 123.45::numeric AS num_col")
            .fetch_all(&mut raw_conn)
            .await?;
        let agent_row = pg_row_to_agent_row(&text_rows[0]);
        assert_eq!(agent_row.get("oid_col"), &Cell::Int(78));
        assert_eq!(
            agent_row.get("num_col"),
            &Cell::Decimal("123.45".to_string())
        );
        let _ = raw_conn.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn fake_mysql_session_covers_mariadb_fallback_params_and_all_cell_types() -> TestResult {
        let port = spawn(|sql| {
            if sql.contains("MAX_EXECUTION_TIME") {
                return FakeReply::Err(
                    1193,
                    "Unknown system variable 'MAX_EXECUTION_TIME'".to_string(),
                );
            }
            if sql.contains("SELECT_ALL_TYPES") {
                return FakeReply::Rows {
                    cols: vec![
                        FakeCol::typed("signed_i", MYSQL_TYPE_LONGLONG, 0, false),
                        FakeCol::typed("u_fits", MYSQL_TYPE_LONG, FLAG_UNSIGNED, false),
                        FakeCol::typed("u_big", MYSQL_TYPE_LONGLONG, FLAG_UNSIGNED, false),
                        FakeCol::typed("f32_col", MYSQL_TYPE_FLOAT, 0, false),
                        FakeCol::typed("f64_col", MYSQL_TYPE_DOUBLE, 0, false),
                        FakeCol::typed("dec_col", MYSQL_TYPE_NEWDECIMAL, 0, false),
                        FakeCol::typed("dt_col", MYSQL_TYPE_DATETIME, 0, false),
                        FakeCol::typed("d_col", MYSQL_TYPE_DATE, 0, false),
                        FakeCol::text("txt_col"),
                        FakeCol::typed("bin_col", MYSQL_TYPE_BLOB, 0, true),
                        FakeCol::typed("id_col", MYSQL_TYPE_BLOB, 0, true),
                        FakeCol::typed("word_col", MYSQL_TYPE_BLOB, 0, true),
                        FakeCol::typed("bit_col", MYSQL_TYPE_BIT, FLAG_UNSIGNED, true),
                        FakeCol::text("nil_col"),
                    ],
                    rows: vec![vec![
                        FakeVal::I64(-42),
                        FakeVal::U64(123),
                        FakeVal::U64(u64::MAX),
                        FakeVal::F32(1.5),
                        FakeVal::F64(2.25),
                        FakeVal::Text(b"987.65".to_vec()),
                        FakeVal::DateTime(2026, 6, 15, 10, 20, 30),
                        FakeVal::Date(2026, 6, 15),
                        FakeVal::Text(b"hello".to_vec()),
                        FakeVal::Text(vec![0xff, 0xfe]),
                        FakeVal::Text(vec![0x0b, 0x00, 0x2f]),
                        FakeVal::Text(b"north".to_vec()),
                        FakeVal::Text(vec![0b101]),
                        FakeVal::Null,
                    ]],
                };
            }
            FakeReply::Ok
        })
        .await?;

        let opts = MySqlConnectOptions::new()
            .host("127.0.0.1")
            .port(port)
            .username("root")
            .password("")
            .ssl_mode(MySqlSslMode::Disabled);
        let mut session = ReadOnlySession::open_mysql(opts, None, SessionError::from).await?;
        assert_eq!(session.engine(), DatabaseAgentEngine::Mysql);

        // Both text protocol (no params) and binary prepared protocol (with params).
        for params in [vec![], vec![Param::Int(10), Param::Text("abc".to_string())]] {
            let sql = if params.is_empty() {
                "SELECT /* SELECT_ALL_TYPES */ 1"
            } else {
                "SELECT /* SELECT_ALL_TYPES */ ?, ?"
            };
            let rows = session.rows(sql, &params).await?;
            assert_eq!(rows.len(), 1);
            let r = &rows[0];
            assert_eq!(r.get("signed_i"), &Cell::Int(-42));
            assert_eq!(r.get("u_fits"), &Cell::Int(123));
            assert_eq!(r.get("u_big"), &Cell::UInt(u64::MAX));
            assert_eq!(r.get("f32_col"), &Cell::Float(1.5));
            assert_eq!(r.get("f64_col"), &Cell::Float(2.25));
            assert_eq!(r.get("dec_col"), &Cell::Decimal("987.65".to_string()));
            assert!(matches!(r.get("dt_col"), Cell::Time(_)));
            assert!(matches!(r.get("d_col"), Cell::Time(_)));
            assert_eq!(r.get("txt_col"), &Cell::Text("hello".to_string()));
            assert_eq!(r.get("bin_col"), &Cell::Bytes(vec![0xff, 0xfe]));
            assert_eq!(r.get("id_col"), &Cell::Bytes(vec![0x0b, 0x00, 0x2f]));
            assert_eq!(r.get("word_col"), &Cell::Text("north".to_string()));
            assert_eq!(r.get("bit_col"), &Cell::Int(5));
            assert_eq!(r.get("nil_col"), &Cell::Null);
        }
        // A person reads a time as the server writes it.
        let sql = "SELECT /* SELECT_ALL_TYPES */ 1";
        let rows = session.rows_of_check(FAILING_ROWS, sql, &[]).await?;
        let written = |name: &str| rows[0].get(name).as_text().unwrap_or_default();
        assert_eq!(written("dt_col"), "2026-06-15 10:20:30");
        assert_eq!(written("d_col"), "2026-06-15");
        assert_eq!(rows[0].get("f32_col"), &Cell::Float(1.5));
        assert_eq!(rows[0].get("nil_col"), &Cell::Null);
        session.close().await;

        // Setup failure closes connection cleanly and returns SessionError.
        let fail_port = spawn(|sql| {
            if sql.contains("SET SESSION TRANSACTION READ ONLY") {
                FakeReply::Err(1045, "access denied on read-only setup".to_string())
            } else {
                FakeReply::Ok
            }
        })
        .await?;
        let fail_opts = MySqlConnectOptions::new()
            .host("127.0.0.1")
            .port(fail_port)
            .username("root")
            .password("")
            .ssl_mode(MySqlSslMode::Disabled);
        let refused = ReadOnlySession::open_mysql(fail_opts, None, SessionError::from).await;
        assert!(refused.is_err());
        Ok(())
    }

    /// A name often has an address where nothing listens. That says nothing of why the database
    /// lets nobody in, wherever it stands in the list.
    #[tokio::test]
    async fn what_an_address_that_answers_says_is_told_and_not_that_another_does_not_listen(
    ) -> TestResult {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let options = MySqlConnectOptions::new()
            .port(listener.local_addr()?.port())
            .username("root")
            .ssl_mode(MySqlSslMode::Disabled);
        let database = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                // The error 1129, in the place of a greeting: 26 bytes, the first of the answer.
                let said = b"\x1a\0\0\0\xff\x69\x04Host 'probe' is blocked";
                let _ = socket.write_all(said).await;
            }
        });
        let answers = IpAddr::from([127, 0, 0, 1]);
        let nobody = IpAddr::from([127, 0, 0, 2]);
        for approved in [[answers, nobody], [nobody, answers]] {
            let session =
                ReadOnlySession::open_mysql(options.clone(), Some(&approved), SessionError::from)
                    .await;
            let error = session.err().map(|error| error.0).unwrap_or_default();
            assert!(error.contains("Host 'probe' is blocked"), "{error}");
        }
        database.abort();
        Ok(())
    }

    async fn session_at(port: u16) -> Result<ReadOnlySession, SessionError> {
        let options = MySqlConnectOptions::new()
            .host("127.0.0.1")
            .port(port)
            .username("root")
            .password("")
            .ssl_mode(MySqlSslMode::Disabled);
        ReadOnlySession::open_mysql(options, None, SessionError::from).await
    }

    #[tokio::test]
    async fn a_statement_runs_once_the_server_has_taken_it_for_one() -> TestResult {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = Arc::clone(&seen);
        let port = spawn(move |sql| {
            if let Ok(mut log) = log.lock() {
                log.push(sql.to_string());
            }
            match sql {
                "SELECT 1 AS a; SELECT 2" => FakeReply::Err(1064, "near 'SELECT 2'".to_string()),
                "SHOW WARNINGS" => FakeReply::Err(1295, "not supported yet".to_string()),
                _ if sql.starts_with("SELECT") => FakeReply::Rows {
                    cols: vec![FakeCol::text("a")],
                    rows: vec![vec![FakeVal::Text(b"1".to_vec())]],
                },
                _ => FakeReply::Ok,
            }
        })
        .await?;
        let mut session = session_at(port).await?;
        let mut sent_for_check = async |check_type: &str, sql: &str| {
            if let Ok(mut seen) = seen.lock() {
                seen.clear();
            }
            let rows = session.rows_of_check(check_type, sql, &[]).await;
            let sent = seen.lock().map_or_else(|_| Vec::new(), |seen| seen.clone());
            (rows.map(|rows| rows.len()).map_err(|error| error.0), sent)
        };
        let mut sent_for = async |sql: &str| sent_for_check(ROW_COUNT, sql).await;
        let begin = "START TRANSACTION READ ONLY";

        // The server reads the text as a statement to prepare, and then runs the same text.
        let one = "SELECT 'a;b' AS a";
        assert_eq!(
            sent_for(one).await,
            (
                Ok(1),
                vec![begin.into(), one.into(), one.into(), "ROLLBACK".into()]
            )
        );
        // Where it takes the text for more than one, none of it runs.
        let two = "SELECT 1 AS a; SELECT 2";
        assert_eq!(
            sent_for(two).await,
            (
                Err("near 'SELECT 2'".to_string()),
                vec![begin.into(), two.into(), "ROLLBACK".into()]
            )
        );
        // Nor does a text that reads nothing, as far as the server tells.
        let block = "BEGIN NOT ATOMIC SELECT 1; SELECT 2; END";
        assert_eq!(
            sent_for(block).await,
            (
                Err(NO_ROWS_REFUSAL.to_string()),
                vec![begin.into(), block.into(), "ROLLBACK".into()]
            )
        );
        // SHOW and EXPLAIN run although a server names no columns for them, or does not prepare
        // them at all.
        for sql in [
            "explain select ';'",
            "-- The tables\nSHOW TABLES;",
            "SHOW TABLES; -- all",
        ] {
            let (rows, sent) = sent_for(sql).await;
            assert_eq!((rows, sent.len()), (Ok(0), 4), "{sql}");
        }
        assert_eq!(
            sent_for("SHOW WARNINGS").await.0,
            Err("not supported yet".to_string())
        );
        assert_eq!(sent_for("SHOW WARNINGS").await.1.len(), 4);
        // A person's query has the time zone the server gives the login. What comes after it has
        // UTC again, however it went.
        for (check_type, sql, runs) in [
            (CUSTOM_SQL, one, vec![one, one]),
            (FAILING_ROWS, one, vec![one, one]),
            (CUSTOM_SQL, two, vec![two]),
        ] {
            let begun = ["SET time_zone = @oneuptime_time_zone", begin];
            let ended = ["ROLLBACK", "SET time_zone = '+00:00'"];
            let expected = [&begun[..], &runs, &ended].concat();
            assert_eq!(sent_for_check(check_type, sql).await.1, expected, "{sql}");
        }
        session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_real_postgresql_reads_comments_and_quoted_text_as_the_check_does() -> TestResult {
        let database = or_skip!(TestPgDatabase::create_empty().await?);
        let options = PgConnectOptions::from_str(database.url())?;
        let mut session = ReadOnlySession::open_postgres(options, None, SessionError::from).await?;
        for (sql, _, number) in READ_AS_POSTGRESQL {
            let rows = session.rows(sql, &[]).await;
            let first = rows.ok().and_then(|mut rows| rows.pop()?.cells.pop());
            assert_eq!(
                first.map(|(_, cell)| cell),
                number.map(Cell::Int),
                "{sql:?}"
            );
        }
        session.close().await;
        Ok(())
    }

    /// The login may write.
    #[tokio::test]
    async fn a_real_server_reads_one_statement_and_writes_nothing() -> TestResult {
        for database in TestMySqlDatabase::on_each_server().await? {
            database
                .execute("CREATE TABLE orders (id INT NOT NULL, note VARCHAR(20))")
                .await?;
            database
                .execute("INSERT INTO orders VALUES (1, 'one'), (2, 'a;b')")
                .await?;
            let options = MySqlConnectOptions::from_str(database.url())?;
            let mut session =
                ReadOnlySession::open_mysql(options, None, SessionError::from).await?;
            let mut read = async |sql: &str| {
                let rows = session.rows(sql, &[]).await?;
                let first = rows.first().and_then(|row| row.cells.first());
                Ok::<_, SessionError>(first.map(|(_, cell)| cell.clone()))
            };

            for (sql, left, number) in READ_AS_MYSQL {
                let number = number.map(|number| Some(Cell::Int(number)));
                assert_eq!(read(sql).await.ok(), number, "{sql:?}");
                // Without its comments a text says the same.
                if !left.contains(['\'', '`']) {
                    assert_eq!(read(left).await.ok(), number, "{left:?}");
                }
            }
            for (sql, first) in [
                (
                    "SELECT note FROM orders WHERE note = 'a;b' -- ;",
                    Cell::Text("a;b".to_string()),
                ),
                ("/* a; b */ SELECT COUNT(*) FROM orders; ", Cell::Int(2)),
                (
                    "SELECT id FROM orders ORDER BY id; # the first",
                    Cell::Int(1),
                ),
            ] {
                assert_eq!(read(sql).await?, Some(first), "{sql}");
            }
            for sql in [
                "SHOW TABLES;",
                "-- The tables\nSHOW TABLES",
                "SHOW TABLES LIKE 'ord%'; -- all",
                "EXPLAIN SELECT * FROM orders WHERE note = 'a;b'",
                "DESCRIBE orders",
                "SHOW FULL PROCESSLIST",
            ] {
                assert!(read(sql).await?.is_some(), "{sql}");
            }
            read("SHOW WARNINGS").await?;
            for sql in [
                "SELECT 1; SELECT 2",
                "SELECT 1; INSERT INTO orders VALUES (3, 'three')",
                "BEGIN NOT ATOMIC SELECT 1; SELECT 2; END",
                "INSERT INTO orders VALUES (3, 'three')",
                "SELECT nothing FROM nowhere",
            ] {
                assert!(read(sql).await.is_err(), "{sql}");
            }
            session.close().await;
            assert_eq!(database.number("SELECT COUNT(*) FROM orders").await?, 2);
        }
        Ok(())
    }

    /// An id kept in bytes, a bit field and a time of day are read as MySQL's own client shows
    /// them, and a zero character in a text is replaced.
    #[tokio::test]
    async fn a_real_server_s_values_of_any_type_are_readable() -> TestResult {
        for database in TestMySqlDatabase::on_each_server().await? {
            for statement in [
                "CREATE TABLE deliveries (id BINARY(4), code VARBINARY(9), flags BIT(3),
                                          opens_at TIME, weight FLOAT, note VARCHAR(9))",
                "INSERT INTO deliveries VALUES (0x0B6B0000, 'north', b'101', '08:05:09', 0.1,
                                                CONCAT('cut', CHAR(0), 'off'))",
            ] {
                database.execute(statement).await?;
            }
            let options = MySqlConnectOptions::from_str(database.url())?;
            let mut session =
                ReadOnlySession::open_mysql(options, None, SessionError::from).await?;
            let rows = session.rows_of_check(FAILING_ROWS, "SELECT * FROM deliveries", &[]);
            let read: Vec<Option<String>> = rows.await?[0].values().map(Cell::as_text).collect();
            let shown = [
                "0x0B6B0000",
                "north",
                "5",
                "08:05:09",
                "0.1",
                "cut\u{FFFD}off",
            ];
            assert_eq!(read, shown.map(|text| Some(text.to_string())));
            session.close().await;
        }
        Ok(())
    }

    /// On a server with a time zone of its own a person's query reads what MySQL's own client
    /// does with the login, and OneUptime's own statements read a moment as the one it was.
    #[tokio::test]
    async fn a_real_server_counts_minutes_in_its_own_time_zone() -> TestResult {
        for database in TestMySqlDatabase::on_each_server().await? {
            database.cancel_orders().await?;
            let options = MySqlConnectOptions::from_str(database.url())?;
            let mut session =
                ReadOnlySession::open_mysql(options, None, SessionError::from).await?;
            let mut read = async |check_type: &str, sql: &str| {
                let rows = session.rows_of_check(check_type, sql, &[]).await?;
                let first = rows.first().and_then(|row| row.cells.first());
                Ok::<_, SessionError>(first.map_or(Cell::Null, |(_, cell)| cell.clone()))
            };
            let cancelled = TestMySqlDatabase::CANCELLED_ORDERS;
            assert_eq!(database.number(cancelled).await?, 1);
            assert_eq!(read(CUSTOM_SQL, cancelled).await?, Cell::Int(1));
            // `||` is "or" as long as the server's SQL mode does not say that it joins texts.
            assert_eq!(read(CUSTOM_SQL, "SELECT 1 || 0").await?, Cell::Int(1));

            let newest = "SELECT MAX(noted_at) AS value FROM orders";
            let moment = read(ROW_COUNT, newest).await?;
            let age = read_freshness_age(&moment, Utc::now()).ok_or("no moment")?;
            assert!((60..600).contains(&age), "{age}");
            let text = "SELECT CAST(MAX(noted_at) AS CHAR) AS value FROM orders";
            let as_written = read(CUSTOM_SQL, text).await?;
            assert_eq!(read(CUSTOM_SQL, newest).await?, as_written);
            session.close().await;
        }
        Ok(())
    }

    /// The next approved address is taken when one does not let the session in, and the host is
    /// never looked up in their place.
    #[tokio::test]
    async fn a_mysql_session_is_opened_at_the_first_approved_address_that_lets_it_in() -> TestResult
    {
        let port = spawn(|_| FakeReply::Ok).await?;
        let options = MySqlConnectOptions::new()
            .host("localhost")
            .port(port)
            .username("root")
            .password("")
            .ssl_mode(MySqlSslMode::Disabled);
        let nobody = IpAddr::from([127, 0, 0, 2]);
        let approved = [nobody, IpAddr::from([127, 0, 0, 1])];
        let open = async |approved: &[IpAddr]| {
            ReadOnlySession::open_mysql(options.clone(), Some(approved), SessionError::from).await
        };
        open(&approved).await?.close().await;
        assert!(open(&[nobody]).await.is_err());
        assert_eq!(
            open(&[]).await.err().map(|error| error.0),
            Some("No database address to connect to.".to_string())
        );
        Ok(())
    }
}
