//! PostgreSQL for the SQL Query and Database monitors, as the TS probe ran it with
//! node-postgres (`SqlMonitor.runPostgresQuery`, `DatabaseMonitor.openPostgresSession`).

use crate::monitors::sql::{
    js_iso_string, json_cell, socket_error, tls_error_message, validator::runnable_query, DbError,
    JsRow, RowsRead, SqlConnectionConfig,
};
use chrono::DateTime;
use futures::TryStreamExt;
use ou_http_kit::in_nodes_order;
use serde_json::Value;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow, PgSslMode};
use sqlx::{Column, Connection, Executor, Row, TypeInfo};
use std::time::Duration;

/// The name a SQL Query check's session gives itself (`application_name`).
const SQL_MONITOR_APPLICATION_NAME: &str = "OneUptimeProbe-SQLMonitor";

/// The cursor a SQL Query check reads its rows through.
const CURSOR: &str = "oneuptime_sql_monitor_cursor";

/// An open connection.
pub(crate) struct PgSession {
    connection: PgConnection,
    host: String,
    port: u16,
    /// node-postgres's `query_timeout`: the statement timeout and two seconds more.
    query_timeout: Duration,
}

/// Opens a session named `application_name`. With `read_only_default` every transaction
/// it starts is read-only (`-c default_transaction_read_only=on`).
pub(crate) async fn connect(
    config: &SqlConnectionConfig,
    application_name: &str,
    read_only_default: bool,
) -> Result<PgSession, DbError> {
    let port = config.port()?;
    let timeout = config.connection_timeout();
    let options = connect_options(config, port, application_name, read_only_default);
    let approved = config.pinned_ips.as_deref();
    let connecting = ou_postgres_relay::connect_without_env(&options, approved);
    let connection = tokio::time::timeout(timeout, connecting)
        .await
        .map_err(|_| DbError::timed_out("Connection terminated due to connection timeout"))?
        .map_err(|error| {
            // Of several addresses, it tells of the last one that was tried.
            let addresses = (approved.unwrap_or_default().iter()).map(|&ip| (ip, port).into());
            let last = in_nodes_order(addresses).pop();
            let tried = last.map_or_else(|| config.host.clone(), |last| last.ip().to_string());
            pg_error(error, &tried, port)
        })?;
    Ok(PgSession {
        connection,
        host: config.host.clone(),
        port,
        query_timeout: config.hard_statement_timeout(),
    })
}

/// What a session asks the server for: the statement timeout (and read-only transactions)
/// as settings of the session, TLS when the step wants it (checking the server's
/// certificate unless the step says not to), and nothing from process `PG*` environment
/// variables or password files.
fn connect_options(
    config: &SqlConnectionConfig,
    port: u16,
    application_name: &str,
    read_only_default: bool,
) -> PgConnectOptions {
    let statement_timeout = config.statement_timeout_whole_ms().to_string();
    let mut settings = vec![("statement_timeout", statement_timeout.as_str())];
    if read_only_default {
        settings.push(("default_transaction_read_only", "on"));
    }
    let ssl_mode = match (config.use_ssl, config.reject_unauthorized_ssl) {
        (false, _) => PgSslMode::Disable,
        (true, true) => PgSslMode::VerifyFull,
        (true, false) => PgSslMode::Require,
    };
    let database = if !config.database_name.is_empty() {
        config.database_name.as_str()
    } else if !config.username.is_empty() {
        config.username.as_str()
    } else {
        "postgres"
    };
    ou_postgres_relay::clean_options()
        .host(&config.host)
        .port(port)
        .username(&config.username)
        .password(&config.password)
        .database(database)
        .application_name(application_name)
        .options(settings)
        .statement_cache_capacity(0)
        .ssl_mode(ssl_mode)
}

impl PgSession {
    /// Runs a statement whose rows are not read, over the simple query protocol, as
    /// node-postgres runs every statement.
    pub(crate) async fn execute(&mut self, sql: &str) -> Result<(), DbError> {
        // The connection's own (boxed) futures: those of `RawSql` and `Query` are generic
        // over the executor's lifetime, and the daemon's task could not be proven `Send`.
        let run = self
            .connection
            .execute(sqlx::raw_sql(sqlx::AssertSqlSafe(sql)));
        match tokio::time::timeout(self.query_timeout, run).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(pg_error(error, &self.host, self.port)),
            Err(_) => Err(DbError::timed_out("Query read timeout")),
        }
    }

    /// Runs a query and reads its rows. The server prepares it, and of those it takes one
    /// statement alone.
    pub(crate) async fn fetch(&mut self, sql: &str) -> Result<Vec<JsRow>, DbError> {
        self.fetch_into(sql, RowsRead::kept()).await
    }

    async fn fetch_into(&mut self, sql: &str, mut rows: RowsRead) -> Result<Vec<JsRow>, DbError> {
        let connection = &mut self.connection;
        let read = async {
            let query = sqlx::query(sqlx::AssertSqlSafe(sql)).persistent(false);
            let mut stream = connection.fetch(query);
            while let Some(row) = stream.try_next().await? {
                if let Err(refused) = rows.push(row.len(), || pg_row(&row)) {
                    return Ok::<_, sqlx::Error>(Err(refused));
                }
            }
            Ok(Ok(()))
        };
        match tokio::time::timeout(self.query_timeout, read).await {
            Ok(Ok(read)) => read.map(|()| rows.into_rows()),
            Ok(Err(error)) => Err(pg_error(error, &self.host, self.port)),
            Err(_) => Err(DbError::timed_out("Query read timeout")),
        }
    }

    /// Ends the session.
    pub(crate) async fn close(self) {
        // A connection that does not close in time is dropped instead.
        let _ = tokio::time::timeout(self.query_timeout, self.connection.close()).await;
    }
}

/// Runs a SQL Query check's query (`SqlMonitor.runPostgresQuery`): in a read-only
/// transaction with the statement timeout, reading at most `max_rows + 1` rows through a
/// cursor (the one more tells the rows were capped). The transaction is always rolled
/// back and the connection always closed.
pub(crate) async fn run_query(
    config: &SqlConnectionConfig,
    query: &str,
    max_rows: usize,
) -> Result<Vec<JsRow>, DbError> {
    let mut session = connect(config, SQL_MONITOR_APPLICATION_NAME, true).await?;
    let rows = session.read_through_cursor(config, query, max_rows).await;
    if let Err(error) = session.execute("ROLLBACK").await {
        tracing::debug!("SQL monitor rollback failed: {}", error.message);
    }
    session.close().await;
    rows
}

impl PgSession {
    async fn read_through_cursor(
        &mut self,
        config: &SqlConnectionConfig,
        query: &str,
        max_rows: usize,
    ) -> Result<Vec<JsRow>, DbError> {
        self.execute("START TRANSACTION READ ONLY").await?;
        self.execute(&format!(
            "SET LOCAL statement_timeout = {}",
            config.statement_timeout_whole_ms()
        ))
        .await?;
        let declaration = format!(
            "DECLARE {CURSOR} NO SCROLL CURSOR FOR {}",
            runnable_query(query)
        );
        self.fetch(&declaration).await?;
        let fetch = format!("FETCH FORWARD {} FROM {CURSOR}", max_rows + 1);
        self.fetch_into(&fetch, RowsRead::counted()).await
    }
}

/// A driver error as node-postgres worded it: the server's message, or the socket's.
fn pg_error(error: sqlx::Error, host: &str, port: u16) -> DbError {
    match error {
        sqlx::Error::Database(error) => DbError {
            message: error.message().to_string(),
            code: error.code().map(|code| code.into_owned()),
            ..DbError::default()
        },
        sqlx::Error::Io(error) => socket_error(&error, host, port),
        sqlx::Error::Tls(error) if error.to_string() == "server does not support TLS" => {
            DbError::new("The server does not support SSL connections")
        }
        sqlx::Error::Tls(error) => DbError::new(tls_error_message(error.as_ref(), host, port)),
        sqlx::Error::Protocol(message)
            if message.starts_with("unexpected response from SSLRequest") =>
        {
            DbError::new("There was an error establishing an SSL connection")
        }
        other => DbError::new(other.to_string()),
    }
}

/// A row as node-postgres built it.
fn pg_row(row: &PgRow) -> JsRow {
    let mut out = JsRow::default();
    for (idx, column) in row.columns().iter().enumerate() {
        out.insert(column.name(), pg_cell(row, idx, column.type_info().name()));
    }
    out
}

/// A cell as node-postgres read it and `coerceCell` reported it, by its type's name.
pub(crate) fn pg_cell(row: &PgRow, idx: usize, type_name: &str) -> Value {
    match type_name {
        "BOOL" => row
            .try_get::<Option<bool>, _>(idx)
            .ok()
            .flatten()
            .map_or(Value::Null, Value::Bool),
        "INT2" => row
            .try_get::<Option<i16>, _>(idx)
            .ok()
            .flatten()
            .map_or(Value::Null, |v| Value::Number(v.into())),
        "INT4" => row
            .try_get::<Option<i32>, _>(idx)
            .ok()
            .flatten()
            .map_or(Value::Null, |v| Value::Number(v.into())),
        // node-postgres leaves a bigint as its text, so it never loses digits; the TS probe
        // reported that text (`count(*)` is "5", not 5).
        "INT8" => row
            .try_get::<Option<i64>, _>(idx)
            .ok()
            .flatten()
            .map_or(Value::Null, |v| Value::String(v.to_string())),
        "FLOAT4" => row
            .try_get::<Option<f32>, _>(idx)
            .ok()
            .flatten()
            .and_then(|v| serde_json::Number::from_f64(f64::from(v)))
            .map_or(Value::Null, Value::Number),
        "FLOAT8" => row
            .try_get::<Option<f64>, _>(idx)
            .ok()
            .flatten()
            .and_then(serde_json::Number::from_f64)
            .map_or(Value::Null, Value::Number),
        // node-postgres left these as PostgreSQL's text; the TS probe reported that text.
        "NUMERIC" => pg_binary_cell(row, idx)
            .and_then(pg_numeric_text)
            .map_or(Value::Null, Value::String),
        "TIME" => pg_binary_cell(row, idx)
            .and_then(pg_time_text)
            .map_or(Value::Null, Value::String),
        "TIMETZ" => pg_binary_cell(row, idx)
            .and_then(pg_timetz_text)
            .map_or(Value::Null, Value::String),
        "UUID" => pg_binary_cell(row, idx)
            .and_then(|bytes| uuid::Uuid::from_slice(bytes).ok())
            .map_or(Value::Null, |uuid| Value::String(uuid.to_string())),
        // It parsed these into Dates, which `coerceCell` reported as ISO strings.
        "TIMESTAMP" | "TIMESTAMPTZ" => pg_binary_cell(row, idx)
            .and_then(pg_timestamp_iso)
            .map_or(Value::Null, Value::String),
        "DATE" => pg_binary_cell(row, idx)
            .and_then(pg_date_iso)
            .map_or(Value::Null, Value::String),
        // It parsed JSON with `JSON.parse` (see `json_cell`).
        "JSON" => pg_binary_cell(row, idx)
            .and_then(json_cell)
            .unwrap_or(Value::Null),
        // Binary JSONB is a format version byte (1) followed by the JSON text.
        "JSONB" => pg_binary_cell(row, idx)
            .and_then(|bytes| bytes.strip_prefix(&[1]))
            .and_then(json_cell)
            .unwrap_or(Value::Null),
        "OID" => pg_binary_cell(row, idx)
            .and_then(|bytes| Some(u32::from_be_bytes(bytes.try_into().ok()?)))
            .map_or(Value::Null, |oid| Value::Number(oid.into())),
        // node-postgres returned a Buffer, which `coerceCell` reported as a placeholder.
        "BYTEA" => {
            pg_binary_cell(row, idx).map_or(Value::Null, |_| Value::String("[binary]".to_string()))
        }
        _ => row
            .try_get::<Option<String>, _>(idx)
            .ok()
            .flatten()
            .map_or(Value::Null, Value::String),
    }
}

/// The bytes of a non-NULL cell. Prepared statements, which the executor runs, return
/// every cell in PostgreSQL's binary format.
fn pg_binary_cell(row: &PgRow, idx: usize) -> Option<&[u8]> {
    row.try_get_raw(idx).ok()?.as_bytes().ok()
}

/// Seconds from the Unix epoch to 2000-01-01, PostgreSQL's epoch for binary dates and times.
const PG_EPOCH_UNIX_SECONDS: i64 = 946_684_800;

/// A binary NUMERIC as PostgreSQL prints it: a header of digit count, weight of the first
/// digit, sign and display scale, then base-10000 digits.
fn pg_numeric_text(bytes: &[u8]) -> Option<String> {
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
    // The base-10000 digit worth 10000^(weight - position), zero beyond those stored.
    let digit = |position: i32| {
        usize::try_from(position)
            .ok()
            .and_then(|position| digits.get(position))
            .copied()
            .unwrap_or(0)
    };
    let mut text = String::from(if sign == 0x4000 { "-" } else { "" });
    // The integer part runs from the first digit (or the units, below 1) to the units.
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

/// A binary TIMESTAMP or TIMESTAMPTZ (microseconds since 2000-01-01, UTC for TIMESTAMPTZ)
/// as an ISO string. node-postgres read a TIMESTAMP in the probe's local time zone; this
/// reads it as UTC, the zone the probe's container runs in by default. `infinity` has no
/// date, as it had none in JavaScript.
fn pg_timestamp_iso(bytes: &[u8]) -> Option<String> {
    let micros = i64::from_be_bytes(bytes.try_into().ok()?);
    let unix_micros = micros.checked_add(PG_EPOCH_UNIX_SECONDS * 1_000_000)?;
    DateTime::from_timestamp_micros(unix_micros).map(js_iso_string)
}

/// A binary DATE (days since 2000-01-01) as the ISO string of its midnight.
fn pg_date_iso(bytes: &[u8]) -> Option<String> {
    let days = i64::from(i32::from_be_bytes(bytes.try_into().ok()?));
    DateTime::from_timestamp(PG_EPOCH_UNIX_SECONDS + days * 86_400, 0).map(js_iso_string)
}

/// Microseconds since midnight as PostgreSQL prints a time: `HH:MM:SS[.ffffff]`.
fn pg_time_of_day(micros: i64) -> String {
    let (seconds, fraction) = (micros / 1_000_000, micros % 1_000_000);
    let mut text = format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    if fraction != 0 {
        text.push_str(format!(".{fraction:06}").trim_end_matches('0'));
    }
    text
}

/// A binary TIME as PostgreSQL prints it.
fn pg_time_text(bytes: &[u8]) -> Option<String> {
    Some(pg_time_of_day(i64::from_be_bytes(bytes.try_into().ok()?)))
}

/// A binary TIMETZ (the time, then the zone in seconds west of UTC) as PostgreSQL
/// prints it: `HH:MM:SS[.ffffff]` and the offset as `+HH`, `+HH:MM` or `+HH:MM:SS`.
fn pg_timetz_text(bytes: &[u8]) -> Option<String> {
    let micros = i64::from_be_bytes(bytes.get(..8)?.try_into().ok()?);
    let west = i32::from_be_bytes(bytes.get(8..)?.try_into().ok()?);
    let offset = west.unsigned_abs();
    let (hours, minutes, seconds) = (offset / 3600, offset / 60 % 60, offset % 60);
    let sign = if west <= 0 { '+' } else { '-' };
    let zone = match (minutes, seconds) {
        (0, 0) => format!("{sign}{hours:02}"),
        (_, 0) => format!("{sign}{hours:02}:{minutes:02}"),
        _ => format!("{sign}{hours:02}:{minutes:02}:{seconds:02}"),
    };
    Some(format!("{}{zone}", pg_time_of_day(micros)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::sql::fakes::{self, script, Answer, FakeColumn};
    use crate::monitors::sql::DEFAULT_STATEMENT_TIMEOUT_MS;
    use ou_testkit::{or_skip, CancelledOrders};
    use serde_json::json;
    use sqlx::ConnectOptions as _;
    use std::net::SocketAddr;
    use std::time::Instant;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn config_for(addr: SocketAddr) -> SqlConnectionConfig {
        SqlConnectionConfig::from_json(
            &json!({
                "host": addr.ip().to_string(),
                "port": addr.port(),
                "databaseName": "app",
                "username": "monitor",
                "password": concat!("hun", "ter2"),
                "statementTimeoutInMs": 1,
                "connectionTimeoutInMs": 300,
            }),
            DEFAULT_STATEMENT_TIMEOUT_MS,
        )
    }

    #[test]
    fn sessions_ask_for_what_the_step_sets() -> TestResult {
        let mut config = config_for("127.0.0.1:5432".parse()?);
        let options = connect_options(&config, 5432, SQL_MONITOR_APPLICATION_NAME, true);
        assert_eq!(
            options.get_application_name(),
            Some("OneUptimeProbe-SQLMonitor")
        );
        assert_eq!(
            options.get_options(),
            Some("-c statement_timeout=1 -c default_transaction_read_only=on")
        );
        assert_eq!(options.get_database(), Some("app"));
        assert_eq!(options.get_username(), "monitor");
        assert!(matches!(options.get_ssl_mode(), PgSslMode::Disable));
        config.database_name = String::new();
        config.use_ssl = true;
        let options = connect_options(&config, 5432, "app", false);
        assert_eq!(options.get_options(), Some("-c statement_timeout=1"));
        // Without a database name, PostgreSQL defaults to the username rather than PGDATABASE.
        assert_eq!(options.get_database(), Some("monitor"));
        assert!(matches!(options.get_ssl_mode(), PgSslMode::VerifyFull));
        config.reject_unauthorized_ssl = false;
        let options = connect_options(&config, 5432, "app", false);
        assert!(matches!(options.get_ssl_mode(), PgSslMode::Require));
        Ok(())
    }

    /// The documentation's query counts minutes as the database's own client does with the login.
    /// A time that names its zone is the same moment in each.
    #[tokio::test]
    async fn a_query_counts_minutes_in_the_time_zone_of_its_login() -> TestResult {
        let orders = or_skip!(CancelledOrders::create().await?);
        let url = orders.url();
        let config = SqlConnectionConfig::from_json(
            &json!({
                "host": url.host_str(),
                "port": url.port(),
                "databaseName": url.path().trim_start_matches('/'),
                "username": url.username(),
                "password": url.password(),
            }),
            DEFAULT_STATEMENT_TIMEOUT_MS,
        );
        let moment = "SELECT '2026-12-25 12:00+00'::timestamptz AS moment";
        for (query, name, value) in [
            (CancelledOrders::QUERY, "cancelled", "1"),
            (moment, "moment", "2026-12-25T12:00:00.000Z"),
        ] {
            let mut row = JsRow::default();
            row.insert(name, json!(value));
            assert_eq!(run_query(&config, query, 10).await, Ok(vec![row]));
        }
        Ok(())
    }

    /// The driver keeps each type a server describes inside the one made of it, and lets go of
    /// them a step of the stack for each. This many would end the probe.
    #[tokio::test]
    async fn a_database_that_describes_types_without_end_is_an_error() -> TestResult {
        let port = ou_postgres_relay::testing::serve(100_000, None).await?;
        let mut config = config_for(([127, 0, 0, 1], port).into());
        config.connection_timeout_ms = 20_000.0;
        config.statement_timeout_ms = 20_000.0;
        for pinned in [None, Some(vec![[127, 0, 0, 1].into()])] {
            config.pinned_ips = pinned;
            let refused = run_query(&config, "SELECT price FROM orders", 10).await;
            let refused = refused.err().ok_or("it was read")?.message;
            assert!(refused.contains("more than 100 levels deep"), "{refused}");
        }
        Ok(())
    }

    // The bytes below are what PostgreSQL 15 sends for each value, from
    // `encode(<type>_send(value), 'hex')`.

    #[tokio::test]
    async fn cells_read_as_node_postgres_read_them() -> TestResult {
        let columns = [
            ("healthy", 16),      // BOOL
            ("replicas", 21),     // INT2
            ("connections", 23),  // INT4
            ("bytes", 20),        // INT8
            ("load", 700),        // FLOAT4
            ("lag_seconds", 701), // FLOAT8
            ("role", 25),         // TEXT
            ("note", 25),         // TEXT (NULL)
            ("drift", 700),       // FLOAT4 NaN has no JSON representation
            ("amount", 1700),     // NUMERIC 123.4500
            ("at", 1184),         // TIMESTAMPTZ '2024-01-15 10:30:00.123456+00'
            ("local_at", 1114),   // TIMESTAMP '2024-01-15 10:30:00.5'
            ("day", 1082),        // DATE '2024-01-15'
            ("opens", 1083),      // TIME '10:30:00.5'
            ("opens_tz", 1266),   // TIMETZ '10:30:00+05:30'
            ("id", 2950),         // UUID
            ("doc", 3802),        // JSONB
            ("raw_doc", 114),     // JSON
            ("rel", 26),          // OID
            ("blob", 17),         // BYTEA
            ("missing", 2950),    // UUID (NULL)
        ];
        let mut row = vec![
            Some(vec![1]),
            Some(3i16.to_be_bytes().to_vec()),
            Some(42i32.to_be_bytes().to_vec()),
            Some(9_000_000_000i64.to_be_bytes().to_vec()),
            Some(1.5f32.to_be_bytes().to_vec()),
            Some(2.25f64.to_be_bytes().to_vec()),
            Some(b"primary".to_vec()),
            None,
            Some(f32::NAN.to_be_bytes().to_vec()),
        ];
        for cell in [
            "0002000000000004007b1194",
            "0002b1f843c09c40",
            "0002b1f843c65b20",
            "0000224c",
            "00000008cd15db20",
            "00000008cd0e3a00ffffb2a8",
            "a0eebc999c0b4ef8bb6d6bb9bd380a11",
            "017b2262223a20312c20226161223a205b312c20322e35302c2022782079225d7d",
            "7b2262223a20312c2020226161223a20747275657d",
            "000004eb",
            "0102",
        ] {
            row.push(Some(hex::decode(cell)?));
        }
        row.push(None);
        let columns = columns
            .iter()
            .map(|(name, oid)| FakeColumn::pg(name, *oid))
            .collect();
        // A rollback that fails does not fail the check.
        let server = fakes::postgres(script(vec![
            ("FETCH", Answer::Rows(columns, vec![row])),
            (
                "ROLLBACK",
                Answer::Error("25P01".to_string(), "no transaction".to_string()),
            ),
        ]))
        .await?;
        let rows = run_query(&config_for(server.addr), "SELECT * FROM cells", 10).await;
        assert_eq!(rows.as_ref().err(), None);
        assert_eq!(
            rows.unwrap_or_default()
                .into_iter()
                .map(|row| Value::Object(row.into_map()))
                .collect::<Vec<_>>(),
            [json!({
                "healthy": true,
                "replicas": 3,
                "connections": 42,
                "bytes": "9000000000",
                "load": 1.5,
                "lag_seconds": 2.25,
                "role": "primary",
                "note": null,
                "drift": null,
                "amount": "123.4500",
                "at": "2024-01-15T10:30:00.123Z",
                "local_at": "2024-01-15T10:30:00.500Z",
                "day": "2024-01-15T00:00:00.000Z",
                "opens": "10:30:00.5",
                "opens_tz": "10:30:00+05:30",
                "id": "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
                "doc": r#"{"b":1,"aa":[1,2.5,"x y"]}"#,
                "raw_doc": r#"{"b":1,"aa":true}"#,
                "rel": 1259,
                "blob": "[binary]",
                "missing": null,
            })]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_query_is_rolled_back() -> TestResult {
        let server = fakes::postgres(script(vec![(
            "DECLARE",
            Answer::Error(
                "42P01".to_string(),
                "relation \"missing\" does not exist".to_string(),
            ),
        )]))
        .await?;
        let cancelled = fakes::postgres(script(vec![(
            "FETCH",
            Answer::Error(
                "57014".to_string(),
                "canceling statement due to statement timeout".to_string(),
            ),
        )]))
        .await?;
        let error = run_query(&config_for(cancelled.addr), "SELECT pg_sleep(9)", 5).await;
        assert_eq!(
            error.err().map(|error| error.message).as_deref(),
            Some("canceling statement due to statement timeout")
        );
        assert_eq!(
            cancelled.statements().last().map(String::as_str),
            Some("ROLLBACK")
        );
        let error = run_query(&config_for(server.addr), "SELECT * FROM missing;", 5)
            .await
            .err();
        assert_eq!(
            error,
            Some(DbError {
                message: "relation \"missing\" does not exist".to_string(),
                code: Some("42P01".to_string()),
                ..DbError::default()
            })
        );
        assert_eq!(
            server.statements()[1..],
            [
                "START TRANSACTION READ ONLY",
                "SET LOCAL statement_timeout = 1",
                "DECLARE oneuptime_sql_monitor_cursor NO SCROLL CURSOR FOR SELECT * FROM missing",
                "ROLLBACK",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn statements_that_do_not_answer_time_out() -> TestResult {
        // The query, or a statement before it; the rollback waits on the same silent server,
        // and gives up as well.
        let silent_query = fakes::postgres(script(vec![("FETCH", Answer::Hang)])).await?;
        let silent_start = fakes::postgres(script(vec![("START", Answer::Hang)])).await?;
        let (query_config, start_config) =
            (config_for(silent_query.addr), config_for(silent_start.addr));
        let started = Instant::now();
        let (query, start) = tokio::join!(
            run_query(&query_config, "SELECT 1", 5),
            run_query(&start_config, "SELECT 1", 5),
        );
        let timed_out = Some("Query read timeout".to_string());
        assert_eq!(query.err().map(|error| error.message), timed_out);
        assert_eq!(start.err().map(|error| error.message), timed_out);
        assert!(started.elapsed() < Duration::from_secs(10));
        Ok(())
    }

    #[tokio::test]
    async fn connections_that_fail_say_why() -> TestResult {
        let refusing = fakes::postgres(script(vec![(
            "<connect>",
            Answer::Error(
                "28P01".to_string(),
                "password authentication failed for user \"monitor\"".to_string(),
            ),
        )]))
        .await?;
        let error = connect(&config_for(refusing.addr), "app", false)
            .await
            .err();
        assert_eq!(
            error,
            Some(DbError {
                message: "password authentication failed for user \"monitor\"".to_string(),
                code: Some("28P01".to_string()),
                ..DbError::default()
            })
        );
        let message = |error: Option<DbError>| error.map(|error| error.message);
        let silent = fakes::postgres(script(vec![("<connect>", Answer::Hang)])).await?;
        assert_eq!(
            message(connect(&config_for(silent.addr), "app", false).await.err()).as_deref(),
            Some("Connection terminated due to connection timeout")
        );
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        assert_eq!(
            message(connect(&config_for(closed), "app", false).await.err()),
            Some(format!("connect ECONNREFUSED 127.0.0.1:{}", closed.port()))
        );
        let mut no_port = config_for(closed);
        no_port.port = Err(70_000.0);
        assert_eq!(
            message(connect(&no_port, "app", false).await.err()).as_deref(),
            Some("Port should be >= 0 and < 65536. Received type number (70000).")
        );
        // A server without TLS, when the step asks for it.
        let plain = fakes::postgres(script(Vec::new())).await?;
        let mut tls = config_for(plain.addr);
        tls.use_ssl = true;
        assert_eq!(
            message(connect(&tls, "app", false).await.err()).as_deref(),
            Some("The server does not support SSL connections")
        );
        assert_eq!(plain.statements(), ["<ssl>"]);
        // One that answers the request for TLS with nonsense.
        let garbled = fakes::postgres(script(vec![(
            "<ssl>",
            Answer::Error(String::new(), String::new()),
        )]))
        .await?;
        let mut tls = config_for(garbled.addr);
        tls.use_ssl = true;
        assert_eq!(
            message(connect(&tls, "app", false).await.err()).as_deref(),
            Some("There was an error establishing an SSL connection")
        );
        // One that answers the startup with nonsense.
        let nonsense = fakes::postgres(script(vec![(
            "<connect>",
            Answer::Rows(Vec::new(), Vec::new()),
        )]))
        .await?;
        let error = message(
            connect(&config_for(nonsense.addr), "app", false)
                .await
                .err(),
        );
        assert!(error.is_some_and(|error| error.contains("unexpected message")));
        Ok(())
    }

    #[test]
    fn numeric_cells_read_as_postgresql_prints_them() -> Result<(), Box<dyn std::error::Error>> {
        for (sent, text) in [
            ("0002000000000004007b1194", "123.4500"),
            ("0001ffff40000003000a", "-0.001"),
            ("00010001000000000001", "10000"),
            ("0000000000000000", "0"),
            ("0001fffd0000000a0064", "0.0000000001"),
            ("000300010000000304d2162e2328", "12345678.900"),
            ("00000000c0000000", "NaN"),
            ("00000000d0000020", "Infinity"),
            ("00000000f0000020", "-Infinity"),
        ] {
            assert_eq!(pg_numeric_text(&hex::decode(sent)?).as_deref(), Some(text));
        }
        // A header announcing a digit that is not there.
        assert_eq!(pg_numeric_text(&hex::decode("0001000000000000")?), None);
        Ok(())
    }

    #[test]
    fn date_and_timestamp_cells_read_as_javascript_iso_strings(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // What `Date.prototype.toISOString()` returns for each, in Node v26.
        for (sent, iso) in [
            ("0002b1f843c09c40", Some("2024-01-15T10:30:00.123Z")),
            ("ff1fc63d1bb12000", Some("0000-01-01T00:00:00.000Z")), // 0001-01-01 BC
            ("0487db00298953d8", Some("+012345-06-07T08:09:10.999Z")),
            ("7fffffffffffffff", None), // infinity
            ("8000000000000000", None), // -infinity
        ] {
            assert_eq!(pg_timestamp_iso(&hex::decode(sent)?).as_deref(), iso);
        }
        assert_eq!(pg_timestamp_iso(&[0; 4]), None);
        assert_eq!(
            pg_date_iso(&hex::decode("0000224c")?).as_deref(),
            Some("2024-01-15T00:00:00.000Z")
        );
        assert_eq!(pg_date_iso(&hex::decode("7fffffff")?), None); // infinity
        assert_eq!(pg_date_iso(&hex::decode("80000000")?), None); // -infinity
        assert_eq!(pg_date_iso(&[0; 8]), None);
        Ok(())
    }

    #[test]
    fn time_cells_read_as_postgresql_prints_them() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            pg_time_text(&hex::decode("00000008cd15db20")?).as_deref(),
            Some("10:30:00.5")
        );
        assert_eq!(
            pg_time_text(&hex::decode("000000141dd76000")?).as_deref(),
            Some("24:00:00")
        );
        assert_eq!(pg_time_text(&[0; 4]), None);
        for (sent, text) in [
            ("00000008cd0e3a00ffffb2a8", "10:30:00+05:30"),
            ("00000008cd100ec000007080", "10:30:00.12-08"),
            ("00000008cd0e3a0000003147", "10:30:00-03:30:15"),
        ] {
            assert_eq!(pg_timetz_text(&hex::decode(sent)?).as_deref(), Some(text));
        }
        assert_eq!(pg_timetz_text(&[0; 4]), None);
        assert_eq!(pg_timetz_text(&[0; 10]), None);
        Ok(())
    }

    #[tokio::test]
    async fn pinned_ip_dials_approved_address_without_dns_and_preserves_tls_sni(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let server = fakes::postgres(script(vec![(
            "SELECT 1",
            Answer::Rows(vec![FakeColumn::pg("ok", 23)], vec![vec![Some("1".into())]]),
        )]))
        .await?;
        let mut config = SqlConnectionConfig::from_json(
            &serde_json::json!({
                "host": "db.nonexistent.invalid",
                "port": server.addr.port(),
                "databaseName": "app",
                "username": "monitor",
                "password": "secret",
                "useSsl": true,
                "rejectUnauthorizedSsl": true,
                "connectionTimeoutInMs": 1000,
            }),
            1_000.0,
        );
        // The certificate is compared with the host's name, whatever address is connected to.
        let opts = connect_options(&config, server.addr.port(), "app", true);
        assert_eq!(opts.get_host(), "db.nonexistent.invalid");

        // Live dial using unresolvable hostname + pinned IP succeeds without OS DNS.
        config.use_ssl = false;
        config.pinned_ips = Some(vec![server.addr.ip()]);
        let mut session = connect(&config, "app", false)
            .await
            .map_err(|e| e.message)?;
        let rows = session.fetch("SELECT 1").await.map_err(|e| e.message)?;
        assert_eq!(rows.len(), 1);
        session.close().await;
        Ok(())
    }

    #[test]
    fn connect_options_sets_explicit_database_credentials_and_clears_tls_files() {
        for (username, database_name, expected_db) in [
            ("monitor", "app", "app"),
            ("monitor", "", "monitor"),
            ("", "", "postgres"),
        ] {
            let config = SqlConnectionConfig::from_json(
                &serde_json::json!({
                    "host": "db.example.com",
                    "port": 5432,
                    "databaseName": database_name,
                    "username": username,
                    "password": "",
                    "useSsl": true,
                    "rejectUnauthorizedSsl": true,
                    "connectionTimeoutInMs": 1000,
                }),
                1_000.0,
            );
            let opts = connect_options(&config, 5432, "probe-app", true);
            let dbg = format!("{opts:?}");
            assert_eq!(opts.get_host(), "db.example.com");
            assert_eq!(opts.get_port(), 5432);
            assert_eq!(opts.get_username(), username);
            assert!(dbg.contains(r#"password: Some("")"#), "{dbg}");
            assert_eq!(opts.get_database(), Some(expected_db));
            assert_eq!(opts.get_application_name(), Some("probe-app"));
            let url = opts.to_url_lossy();
            for key in ["sslrootcert", "sslcert", "sslkey"] {
                let value = url
                    .query_pairs()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();
                assert!(
                    value.is_empty(),
                    "{key} must not inherit process TLS files: {value:?}"
                );
            }
        }
    }
}
