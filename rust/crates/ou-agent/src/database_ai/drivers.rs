//! The connections the Database AI agent talks through (Node's `Executors/Database/
//! DatabaseDrivers.ts`): PostgreSQL and MySQL/MariaDB through sqlx, Redis over its own protocol
//! ([`super::resp`]), MongoDB over its wire protocol ([`super::mongo_wire`]) - behind the few
//! calls the diagnostics make, so the executor and its diagnostics never touch a driver directly
//! and the tests can replace any of them.
//!
//! Every connection is one connection for one job:
//! - made with exactly the options the executor built from its own environment (host, port,
//!   login, TLS, a connect timeout), never a URL with the login in it, never a pool, never a
//!   retry or a reconnect;
//! - closed politely, giving up after [`CLOSE_TIMEOUT`], or dropped at once (a statement that
//!   outlived the job's time budget).
//!
//! MySQL never takes a `LOAD DATA LOCAL` request (sqlx does not offer the capability), so a
//! hostile server can never ask the agent for a file. Statements that MySQL supports preparing
//! (`SELECT`, `SET`, etc.) are sent through parameterized `sqlx::query(...).bind(...)` with no
//! string interpolation; only the two MySQL administrative statements that cannot be prepared
//! (`KILL QUERY`/`KILL CONNECTION` with a strictly positive `i64` id, and
//! `SHOW GLOBAL VARIABLES WHERE Variable_name = ?` with a strict `[A-Za-z0-9_.-]` setting name)
//! use [`build_unpreparable_mysql_sql`].

use super::net::{io_failure, tls_failure, DatabaseTlsOptions};
use super::resp::{RespConnectOptions, RespConnection};
use super::settings::DatabaseTlsMode;
use super::types::DbError;
use super::value::{iso_text, Obj, Val};
use async_trait::async_trait;
use chrono::{NaiveDate, NaiveDateTime};
use ou_database_agent::session::connect_mysql;
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlRow, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow, PgSslMode};
use sqlx::{AssertSqlSafe, Column, Connection, Row as _, TypeInfo, ValueRef};
use std::net::IpAddr;
use std::time::Duration;

/// How long `close` waits for a polite goodbye before dropping the connection.
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// How much longer than its connect timeout a driver gets to report its own reason.
pub const CONNECT_GRACE: Duration = Duration::from_millis(250);

/// What a connection is made with.
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseConnectOptions {
    pub host: String,
    pub port: u16,
    /// "" when the server has no users (Redis, MongoDB without auth).
    pub username: String,
    pub password: String,
    /// PostgreSQL: the database to connect to. MongoDB: the authentication database.
    pub database: String,
    pub tls: DatabaseTlsOptions,
    pub connect_timeout: Duration,
    /// How the connection names itself to the server.
    pub application_name: String,
}

impl std::fmt::Debug for DatabaseConnectOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseConnectOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("database", &self.database)
            .field("tls", &self.tls.mode)
            .field("connect_timeout", &self.connect_timeout)
            .finish_non_exhaustive()
    }
}

/// A value a statement is given for a placeholder.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlParam {
    Int(i64),
    Float(f64),
    /// Text, or a NULL of text.
    Text(Option<String>),
    /// A text array (PostgreSQL), or a NULL of one.
    TextArray(Option<Vec<String>>),
}

/// A PostgreSQL or MySQL connection.
#[async_trait]
pub trait SqlConnection: Send {
    /// One statement, with its placeholders' values; the rows it returned (none for a
    /// statement that returns none).
    async fn query(&mut self, sql: &str, params: &[SqlParam]) -> Result<Vec<Obj>, DbError>;
    /// Says goodbye (dropping the connection instead drops it at once).
    async fn close(self: Box<Self>);
}

/// A Redis connection.
#[async_trait]
pub trait RedisConnection: Send {
    /// One command, its arguments as separate words (never one string).
    async fn command(&mut self, name: &str, args: &[String]) -> Result<Val, DbError>;
    async fn close(self: Box<Self>);
}

/// A MongoDB connection.
#[async_trait]
pub trait MongoConnection: Send {
    /// One database command on one database; the reply as relaxed Extended JSON.
    async fn command(&mut self, database: &str, command: Obj) -> Result<Obj, DbError>;
    async fn close(self: Box<Self>);
}

/// Opens connections (a test seam: the agent always uses [`NativeDrivers`]).
#[async_trait]
pub trait DatabaseDrivers: Send + Sync {
    async fn connect_postgres(
        &self,
        options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn SqlConnection>, DbError>;
    async fn connect_mysql(
        &self,
        options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn SqlConnection>, DbError>;
    async fn connect_redis(
        &self,
        options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn RedisConnection>, DbError>;
    async fn connect_mongo(
        &self,
        options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn MongoConnection>, DbError>;
}

/// The real connections.
#[derive(Debug, Clone, Copy, Default)]
pub struct NativeDrivers;

/// A connect that may not outlive its timeout, whatever the driver does: the driver gets
/// [`CONNECT_GRACE`] more to report its own reason first.
async fn within_connect_timeout<T>(
    options: &DatabaseConnectOptions,
    connect: impl std::future::Future<Output = Result<T, DbError>>,
) -> Result<T, DbError> {
    let ms = options.connect_timeout.as_millis().max(1);
    match tokio::time::timeout(options.connect_timeout + CONNECT_GRACE, connect).await {
        Ok(result) => result,
        Err(_) => Err(DbError::coded(
            "ETIMEDOUT",
            format!("connect ETIMEDOUT: no answer within {ms} ms"),
        )),
    }
}

// ---- Errors -----------------------------------------------------------------------------------

/// A sqlx error as the Node driver would have reported it: the server's SQLSTATE and words, the
/// socket's name for a failure, TLS failures by their certificate problem.
pub fn sql_error(err: sqlx::Error, endpoint: &str, engine_is_mysql: bool) -> DbError {
    match err {
        sqlx::Error::Database(database) => {
            let errno = if engine_is_mysql {
                database
                    .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
                    .map(|mysql| i64::from(mysql.number()))
            } else {
                None
            };
            DbError {
                code: database.code().map(|code| code.into_owned()),
                errno,
                message: database.message().to_string(),
                ..DbError::default()
            }
        }
        sqlx::Error::Io(io) => io_failure(&io, endpoint),
        sqlx::Error::Tls(tls) => {
            let text = tls.to_string();
            if text.contains("server does not support TLS") {
                return if engine_is_mysql {
                    DbError::coded(
                        "HANDSHAKE_NO_SSL_SUPPORT",
                        "Server does not support secure connection",
                    )
                } else {
                    DbError::message("The server does not support SSL connections")
                };
            }
            if let Some(failure) = tls_failure(tls.as_ref()) {
                return failure;
            }
            match tls.downcast_ref::<std::io::Error>() {
                Some(inner) => io_failure(inner, endpoint),
                None => DbError::coded("EPROTO", text),
            }
        }
        sqlx::Error::PoolTimedOut => DbError::coded("ETIMEDOUT", "connect ETIMEDOUT"),
        other => DbError::message(other.to_string()),
    }
}

// ---- PostgreSQL ---------------------------------------------------------------------------------

/// Every connection setting given explicitly, as Node's pg was given them (pg falls back to the
/// PG* variables and `~/.pgpass` only for what it is not given: here, a password).
pub fn postgres_connect_options(options: &DatabaseConnectOptions) -> PgConnectOptions {
    let mut pg = PgConnectOptions::new()
        .host(&options.host)
        .port(options.port)
        .username(&options.username)
        .database(&options.database)
        .application_name(&options.application_name)
        .statement_cache_capacity(0)
        .ssl_mode(match options.tls.mode {
            DatabaseTlsMode::Off => PgSslMode::Disable,
            DatabaseTlsMode::Verify => PgSslMode::VerifyFull,
            DatabaseTlsMode::NoVerify => PgSslMode::Require,
        });
    if !options.password.is_empty() {
        pg = pg.password(&options.password);
    }
    if let (DatabaseTlsMode::Verify, Some(ca)) = (options.tls.mode, &options.tls.ca) {
        pg = pg.ssl_root_cert_from_pem(ca.as_bytes().to_vec());
    }
    // An address is the one connected to, whatever the environment's PGHOSTADDR says.
    if let Ok(ip) = options.host.parse::<IpAddr>() {
        pg = pg.hostaddr(ip);
    }
    pg
}

struct PostgresSql {
    connection: Option<PgConnection>,
    endpoint: String,
}

/// A cell as node-postgres reads it: `int8` and `numeric` as their text, the other numbers as
/// numbers, times as `toISOString`, booleans as booleans, the rest as text.
fn postgres_cell(row: &PgRow, index: usize, type_name: &str) -> Val {
    let Ok(raw) = row.try_get_raw(index) else {
        return Val::Null;
    };
    if raw.is_null() {
        return Val::Null;
    }
    let number = |value: Option<f64>| value.map_or(Val::Null, Val::Num);
    match type_name {
        "BOOL" => row.try_get::<bool, _>(index).map_or(Val::Null, Val::Bool),
        "INT2" => number(row.try_get::<i16, _>(index).ok().map(f64::from)),
        "INT4" => number(row.try_get::<i32, _>(index).ok().map(f64::from)),
        "OID" => number(
            row.try_get::<sqlx::postgres::types::Oid, _>(index)
                .ok()
                .map(|oid| f64::from(oid.0)),
        ),
        "INT8" => row
            .try_get::<i64, _>(index)
            .map_or(Val::Null, |value| Val::Str(value.to_string())),
        "FLOAT4" => number(row.try_get::<f32, _>(index).ok().map(f64::from)),
        "FLOAT8" => number(row.try_get::<f64, _>(index).ok()),
        "NUMERIC" => {
            let text = match raw.format() {
                sqlx::postgres::PgValueFormat::Text => raw.as_str().ok().map(str::to_string),
                sqlx::postgres::PgValueFormat::Binary => raw
                    .as_bytes()
                    .ok()
                    .and_then(ou_database_agent::session::pg_numeric_text),
            };
            text.map_or(Val::Null, Val::Str)
        }
        "TIMESTAMPTZ" => row
            .try_get::<chrono::DateTime<chrono::Utc>, _>(index)
            .map_or(Val::Null, |at| Val::Str(iso_text(&at))),
        "TIMESTAMP" => row
            .try_get::<NaiveDateTime, _>(index)
            .map_or(Val::Null, |at| Val::Str(iso_text(&at.and_utc()))),
        "DATE" => row
            .try_get::<NaiveDate, _>(index)
            .ok()
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .map_or(Val::Null, |at| Val::Str(iso_text(&at.and_utc()))),
        _ => match raw.as_bytes() {
            Ok(bytes) => match std::str::from_utf8(bytes) {
                Ok(text) => Val::Str(text.to_string()),
                Err(_) => Val::Str(format!("<{} bytes>", bytes.len())),
            },
            Err(_) => Val::Null,
        },
    }
}

fn postgres_row(row: &PgRow) -> Obj {
    row.columns()
        .iter()
        .enumerate()
        .map(|(index, column)| {
            (
                column.name().to_string(),
                postgres_cell(row, index, column.type_info().name()),
            )
        })
        .collect()
}

#[async_trait]
impl SqlConnection for PostgresSql {
    async fn query(&mut self, sql: &str, params: &[SqlParam]) -> Result<Vec<Obj>, DbError> {
        let Some(connection) = self.connection.as_mut() else {
            return Err(DbError::message("Connection is closed."));
        };
        let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
        for param in params {
            query = match param {
                SqlParam::Int(value) => query.bind(*value),
                SqlParam::Float(value) => query.bind(*value),
                SqlParam::Text(value) => query.bind(value.clone()),
                SqlParam::TextArray(value) => query.bind(value.clone()),
            };
        }
        let rows = query
            .fetch_all(&mut *connection)
            .await
            .map_err(|err| sql_error(err, &self.endpoint, false))?;
        Ok(rows.iter().map(postgres_row).collect())
    }

    async fn close(mut self: Box<Self>) {
        if let Some(connection) = self.connection.take() {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, connection.close()).await;
        }
    }
}

// ---- MySQL / MariaDB ----------------------------------------------------------------------------

/// The connection options: utf8mb4, TLS as the switches say.
pub fn mysql_connect_options(options: &DatabaseConnectOptions) -> MySqlConnectOptions {
    let mut mysql = MySqlConnectOptions::new()
        .host(&options.host)
        .port(options.port)
        .username(&options.username)
        .password(&options.password)
        .charset("utf8mb4")
        .statement_cache_capacity(0)
        .set_names(false)
        .ssl_mode(match (options.tls.mode, &options.tls.ca) {
            (DatabaseTlsMode::Off, _) => MySqlSslMode::Disabled,
            // The certificate MySQL makes itself names no host, so Node's driver never looked at
            // the name. The CA's signature is enough where it is one's own CA.
            (DatabaseTlsMode::Verify, Some(_)) => MySqlSslMode::VerifyCa,
            (DatabaseTlsMode::Verify, None) => MySqlSslMode::VerifyIdentity,
            (DatabaseTlsMode::NoVerify, _) => MySqlSslMode::Required,
        });
    if let (DatabaseTlsMode::Verify, Some(ca)) = (options.tls.mode, &options.tls.ca) {
        mysql = mysql.ssl_ca_from_pem(ca.as_bytes().to_vec());
    }
    mysql
}

/// Returns `true` when `sql` can be sent to MySQL/MariaDB via server-side parameterized
/// `sqlx::query(...).bind(...)`. Administrative `SHOW` and `KILL` statements cannot be
/// prepared by MySQL (`ER_UNSUPPORTED_PS`) and use [`build_unpreparable_mysql_sql`].
pub fn is_preparable_mysql_statement(sql: &str) -> bool {
    let first_word = sql
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !matches!(first_word.as_str(), "SHOW" | "KILL")
}

/// Validates a MySQL system variable name strictly against `[A-Za-z0-9_.-]{1,128}`
/// (matching `ou-resource-policy`'s `SettingName` rule, with zero quotes, wildcards,
/// whitespace, or escape characters).
fn is_safe_mysql_setting_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Builds the exact SQL for MySQL statements that the server does not allow preparing
/// (`SHOW ...` and `KILL ...`), rejecting arbitrary parameterization and validating
/// setting names / integer session IDs strictly instead of hand-escaping arbitrary strings.
pub fn build_unpreparable_mysql_sql(sql: &str, params: &[SqlParam]) -> Result<String, DbError> {
    let trimmed = sql.trim();
    if params.is_empty() {
        if trimmed.contains('?') {
            return Err(DbError::message(
                "Missing parameter for unpreparable MySQL statement.",
            ));
        }
        return Ok(sql.to_string());
    }
    match (trimmed, params) {
        ("KILL QUERY ?", [SqlParam::Int(id)]) if *id > 0 => Ok(format!("KILL QUERY {id}")),
        ("KILL CONNECTION ?", [SqlParam::Int(id)]) if *id > 0 => {
            Ok(format!("KILL CONNECTION {id}"))
        }
        ("SHOW GLOBAL VARIABLES WHERE Variable_name = ?", [SqlParam::Text(Some(name))])
            if is_safe_mysql_setting_name(name) =>
        {
            Ok(format!(
                "SHOW GLOBAL VARIABLES WHERE Variable_name = '{name}'"
            ))
        }
        _ => Err(DbError::message(
            "Unsupported or unsafe parameter for unpreparable MySQL statement.",
        )),
    }
}

struct MySql {
    connection: Option<MySqlConnection>,
    endpoint: String,
}

/// A cell as mysql2 reads it with `supportBigNumbers`, `bigNumberStrings` and `dateStrings`:
/// the smaller whole numbers and floats as numbers, a BIGINT and a DECIMAL as their text, dates
/// as the server wrote them, bytes as their size, the rest as text. Works identically for both
/// binary prepared-statement rows (`sqlx::query`) and text-protocol rows (`sqlx::raw_sql`).
fn mysql_cell(row: &MySqlRow, index: usize, type_name: &str) -> Val {
    let Ok(raw) = row.try_get_raw(index) else {
        return Val::Null;
    };
    if raw.is_null() {
        return Val::Null;
    }
    let unsigned = type_name.ends_with("UNSIGNED");
    let base_type = type_name.split(' ').next().unwrap_or_default();
    match base_type {
        "BOOLEAN" | "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "YEAR" => {
            if unsigned {
                row.try_get_unchecked::<u64, _>(index)
                    .map_or(Val::Null, |v| Val::Num(v as f64))
            } else {
                row.try_get_unchecked::<i64, _>(index)
                    .map_or(Val::Null, |v| Val::Num(v as f64))
            }
        }
        "BIGINT" => {
            if unsigned {
                row.try_get_unchecked::<u64, _>(index)
                    .map_or(Val::Null, |v| Val::Str(v.to_string()))
            } else {
                row.try_get_unchecked::<i64, _>(index)
                    .map_or(Val::Null, |v| Val::Str(v.to_string()))
            }
        }
        "FLOAT" => row
            .try_get_unchecked::<f32, _>(index)
            .map_or(Val::Null, |v| Val::Num(f64::from(v))),
        "DOUBLE" => row
            .try_get_unchecked::<f64, _>(index)
            .map_or(Val::Null, Val::Num),
        "DECIMAL" => row
            .try_get_unchecked::<String, _>(index)
            .map_or(Val::Null, Val::Str),
        "DATETIME" | "TIMESTAMP" => row
            .try_get_unchecked::<NaiveDateTime, _>(index)
            .map_or(Val::Null, |dt| {
                Val::Str(dt.format("%Y-%m-%d %H:%M:%S").to_string())
            }),
        "DATE" => row
            .try_get_unchecked::<NaiveDate, _>(index)
            .map_or(Val::Null, |d| Val::Str(d.format("%Y-%m-%d").to_string())),
        "BIT" | "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB"
        | "GEOMETRY" => row
            .try_get_unchecked::<Vec<u8>, _>(index)
            .map_or(Val::Null, |bytes| {
                Val::Str(format!("<{} bytes>", bytes.len()))
            }),
        _ => row
            .try_get_unchecked::<Vec<u8>, _>(index)
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .map_or(Val::Null, Val::Str),
    }
}

fn mysql_row(row: &MySqlRow) -> Obj {
    row.columns()
        .iter()
        .enumerate()
        .map(|(index, column)| {
            (
                column.name().to_string(),
                mysql_cell(row, index, column.type_info().name()),
            )
        })
        .collect()
}

#[async_trait]
impl SqlConnection for MySql {
    async fn query(&mut self, sql: &str, params: &[SqlParam]) -> Result<Vec<Obj>, DbError> {
        let Some(connection) = self.connection.as_mut() else {
            return Err(DbError::message("Connection is closed."));
        };
        let rows = if is_preparable_mysql_statement(sql) {
            let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
            for param in params {
                query = match param {
                    SqlParam::Int(value) => query.bind(*value),
                    SqlParam::Float(value) => query.bind(*value),
                    SqlParam::Text(value) => query.bind(value.clone()),
                    SqlParam::TextArray(_) => {
                        return Err(DbError::message(
                            "MySQL statements do not accept array bind parameters.",
                        ));
                    }
                };
            }
            query
                .fetch_all(&mut *connection)
                .await
                .map_err(|err| sql_error(err, &self.endpoint, true))?
        } else {
            let statement = build_unpreparable_mysql_sql(sql, params)?;
            sqlx::raw_sql(AssertSqlSafe(statement))
                .fetch_all(&mut *connection)
                .await
                .map_err(|err| sql_error(err, &self.endpoint, true))?
        };
        Ok(rows.iter().map(mysql_row).collect())
    }

    async fn close(mut self: Box<Self>) {
        if let Some(connection) = self.connection.take() {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, connection.close()).await;
        }
    }
}

// ---- Redis ----------------------------------------------------------------------------------------

struct Redis {
    connection: Option<RespConnection>,
}

#[async_trait]
impl RedisConnection for Redis {
    async fn command(&mut self, name: &str, args: &[String]) -> Result<Val, DbError> {
        match self.connection.as_mut() {
            Some(connection) => connection.command(name, args).await,
            None => Err(DbError::message("Connection is closed.")),
        }
    }

    async fn close(mut self: Box<Self>) {
        if let Some(connection) = self.connection.take() {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, connection.quit()).await;
        }
    }
}

#[async_trait]
impl DatabaseDrivers for NativeDrivers {
    async fn connect_postgres(
        &self,
        options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn SqlConnection>, DbError> {
        let endpoint = super::settings::format_database_endpoint(&options.host, options.port);
        let pg = postgres_connect_options(options);
        let connection = within_connect_timeout(options, async {
            ou_postgres_relay::connect(&pg)
                .await
                .map_err(|err| sql_error(err, &endpoint, false))
        })
        .await?;
        Ok(Box::new(PostgresSql {
            connection: Some(connection),
            endpoint,
        }))
    }

    async fn connect_mysql(
        &self,
        options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn SqlConnection>, DbError> {
        let endpoint = super::settings::format_database_endpoint(&options.host, options.port);
        let mysql = mysql_connect_options(options);
        let connection = within_connect_timeout(options, async {
            connect_mysql(&mysql)
                .await
                .map_err(|err| sql_error(err, &endpoint, true))
        })
        .await?;
        Ok(Box::new(MySql {
            connection: Some(connection),
            endpoint,
        }))
    }

    async fn connect_redis(
        &self,
        options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn RedisConnection>, DbError> {
        let resp = RespConnectOptions {
            host: options.host.clone(),
            port: options.port,
            username: options.username.clone(),
            password: options.password.clone(),
            tls: options.tls.clone(),
            client_name: options.application_name.clone(),
        };
        let connection =
            within_connect_timeout(options, async { RespConnection::connect(&resp).await }).await?;
        Ok(Box::new(Redis {
            connection: Some(connection),
        }))
    }

    async fn connect_mongo(
        &self,
        options: &DatabaseConnectOptions,
    ) -> Result<Box<dyn MongoConnection>, DbError> {
        let connection = within_connect_timeout(options, async {
            super::mongo_wire::MongoWireConnection::connect(options).await
        })
        .await?;
        Ok(Box::new(connection))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_testkit::{or_skip, CancelledOrders, FreshMySql, MySqlLogin};

    /// What OneUptime AI asks counts minutes as the database's own client does with the login of
    /// the agent. A time that names its zone is the same moment in each.
    #[tokio::test]
    async fn a_postgresql_session_has_the_time_zone_of_its_login(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let orders = or_skip!(CancelledOrders::create().await?);
        let url = orders.url();
        let options = DatabaseConnectOptions {
            host: url.host_str().unwrap_or_default().into(),
            port: url.port().ok_or("no port")?,
            username: url.username().into(),
            password: url.password().unwrap_or_default().into(),
            database: url.path().trim_start_matches('/').into(),
            tls: DatabaseTlsOptions {
                mode: DatabaseTlsMode::Off,
                ca: None,
            },
            connect_timeout: Duration::from_secs(15),
            application_name: "oneuptime-database-ai-agent".into(),
        };
        let mut connection = NativeDrivers.connect_postgres(&options).await?;
        let rows = connection.query(CancelledOrders::QUERY, &[]).await?;
        assert_eq!(rows[0].at("cancelled"), Val::Str("1".into()));
        let moment = "SELECT '2026-12-25 12:00+00'::timestamptz AS moment";
        let rows = connection.query(moment, &[]).await?;
        assert_eq!(
            rows[0].at("moment"),
            Val::Str("2026-12-25T12:00:00.000Z".into())
        );
        connection.close().await;
        Ok(())
    }

    /// It remembers nobody's login yet, and speaks no TLS.
    #[tokio::test]
    async fn a_mysql_that_has_just_started_lets_the_agent_in() -> std::io::Result<()> {
        for account in [MySqlLogin::CachingSha2, MySqlLogin::Sha256] {
            let database = FreshMySql::start(MySqlLogin::CachingSha2, account, None).await?;
            let connection = NativeDrivers
                .connect_mysql(&DatabaseConnectOptions {
                    host: "127.0.0.1".into(),
                    port: database.port(),
                    username: FreshMySql::USER.into(),
                    password: FreshMySql::PASSWORD.into(),
                    database: String::new(),
                    tls: DatabaseTlsOptions {
                        mode: DatabaseTlsMode::Off,
                        ca: None,
                    },
                    connect_timeout: Duration::from_secs(15),
                    application_name: "oneuptime-database-ai-agent".into(),
                })
                .await;
            assert!(connection.is_ok(), "{account:?}: {:?}", connection.err());
            assert_eq!(database.signed_in(), 1);
        }
        Ok(())
    }

    #[test]
    fn mysql_statements_use_prepared_binds_and_strictly_validate_unpreparable_admin_sql() {
        assert!(is_preparable_mysql_statement(
            "SELECT * FROM information_schema.PROCESSLIST WHERE USER = ? LIMIT ?"
        ));
        assert!(is_preparable_mysql_statement(
            "SET SESSION max_execution_time = ?"
        ));
        assert!(!is_preparable_mysql_statement(
            "SHOW GLOBAL VARIABLES WHERE Variable_name = ?"
        ));
        assert!(!is_preparable_mysql_statement("KILL QUERY ?"));
        assert!(!is_preparable_mysql_statement("KILL CONNECTION ?"));

        assert_eq!(
            build_unpreparable_mysql_sql("SHOW GLOBAL VARIABLES", &[]),
            Ok("SHOW GLOBAL VARIABLES".to_string())
        );
        assert_eq!(
            build_unpreparable_mysql_sql("KILL QUERY ?", &[SqlParam::Int(42)]),
            Ok("KILL QUERY 42".to_string())
        );
        assert_eq!(
            build_unpreparable_mysql_sql("KILL CONNECTION ?", &[SqlParam::Int(9)]),
            Ok("KILL CONNECTION 9".to_string())
        );
        assert_eq!(
            build_unpreparable_mysql_sql(
                "SHOW GLOBAL VARIABLES WHERE Variable_name = ?",
                &[SqlParam::Text(Some("max_connections".into()))]
            ),
            Ok("SHOW GLOBAL VARIABLES WHERE Variable_name = 'max_connections'".to_string())
        );

        // Reject SQL injection attempts, invalid setting names, non-positive IDs, and arbitrary SQL.
        assert!(build_unpreparable_mysql_sql(
            "SHOW GLOBAL VARIABLES WHERE Variable_name = ?",
            &[SqlParam::Text(Some("max_connections' OR '1'='1".into()))]
        )
        .is_err());
        assert!(build_unpreparable_mysql_sql(
            "SHOW GLOBAL VARIABLES WHERE Variable_name = ?",
            &[SqlParam::Text(Some("-bad".into()))]
        )
        .is_err());
        assert!(build_unpreparable_mysql_sql("KILL QUERY ?", &[SqlParam::Int(0)]).is_err());
        assert!(build_unpreparable_mysql_sql("KILL QUERY ?", &[SqlParam::Int(-5)]).is_err());
        assert!(build_unpreparable_mysql_sql("KILL QUERY ?", &[]).is_err());
        assert!(build_unpreparable_mysql_sql(
            "SHOW TABLES LIKE ?",
            &[SqlParam::Text(Some("users".into()))]
        )
        .is_err());
    }

    #[test]
    fn a_postgresql_connection_is_given_every_setting() {
        let options = DatabaseConnectOptions {
            host: "10.0.0.5".into(),
            port: 5433,
            username: "monitor".into(),
            password: String::new(),
            database: "postgres".into(),
            tls: DatabaseTlsOptions {
                mode: DatabaseTlsMode::Verify,
                ca: None,
            },
            connect_timeout: Duration::from_secs(1),
            application_name: "oneuptime-database-ai-agent".into(),
        };
        let pg = postgres_connect_options(&options);
        assert_eq!(pg.get_host(), "10.0.0.5");
        assert_eq!(pg.get_port(), 5433);
        assert_eq!(pg.get_username(), "monitor");
        assert_eq!(pg.get_database(), Some("postgres"));
        assert_eq!(
            pg.get_application_name(),
            Some("oneuptime-database-ai-agent")
        );
        assert!(matches!(pg.get_ssl_mode(), PgSslMode::VerifyFull));
        let mysql = mysql_connect_options(&DatabaseConnectOptions {
            tls: DatabaseTlsOptions {
                mode: DatabaseTlsMode::NoVerify,
                ca: None,
            },
            ..options
        });
        assert!(matches!(mysql.get_ssl_mode(), MySqlSslMode::Required));
        assert_eq!(mysql.get_charset(), "utf8mb4");
    }
}
