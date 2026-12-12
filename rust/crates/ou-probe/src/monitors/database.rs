//! SQL query monitor (`SqlMonitor`) and Database Health catalog monitor (`DatabaseMonitor`).
//!
//! - `SqlMonitor`: read-only SQL guard, credential/DSN error sanitizer, compact projection
//!   (`rowCount`, `scalarValue`, `firstRow`, `isRowsCapped`) backed by `sqlx` for PostgreSQL
//!   plus an extensible `SqlEngineDispatcher` trait for MySQL, MSSQL, MongoDB, Redis, and Elasticsearch.
//! - `DatabaseMonitor`: partial-collection catalog health collector returning `metrics`,
//!   `collectedGroups`, and `unavailableGroups` (with `MissingPermission`, `NotSupportedByEngine`,
//!   `Timeout`, `Error` and copy-pasteable `remediation` GRANTs).

use crate::monitors::custom_code::js_number_to_string;
use crate::wire::{
    DatabaseMetricGroupStatus, DatabaseMetricGroupUnavailableReason, DatabaseMonitorResponse,
    SqlMonitorResponse,
};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Column, Row, TypeInfo};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Supported database engines for `SqlMonitor` and `DatabaseMonitor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseEngine {
    /// PostgreSQL (native live execution via `sqlx`).
    Postgres,
    /// MySQL / MariaDB.
    Mysql,
    /// Microsoft SQL Server / Azure SQL.
    Mssql,
    /// MongoDB.
    Mongodb,
    /// Redis / Valkey.
    Redis,
    /// Elasticsearch / OpenSearch.
    Elasticsearch,
}

impl DatabaseEngine {
    /// Parses a case-insensitive engine string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" | "pg" => Some(Self::Postgres),
            "mysql" | "mariadb" => Some(Self::Mysql),
            "mssql" | "sqlserver" | "sql_server" => Some(Self::Mssql),
            "mongo" | "mongodb" => Some(Self::Mongodb),
            "redis" | "valkey" => Some(Self::Redis),
            "elasticsearch" | "opensearch" | "elastic" => Some(Self::Elasticsearch),
            _ => None,
        }
    }
}

/// Configuration for a `SqlMonitor` execution.
#[derive(Debug, Clone)]
pub struct SqlMonitorRequest {
    /// Database engine.
    pub engine: DatabaseEngine,
    /// Connection string / DSN (never returned in responses or errors).
    pub connection_string: String,
    /// SQL / command query to run.
    pub query: String,
    /// Maximum rows retained for `rowCount` (`isRowsCapped` set if truncated).
    pub max_rows: usize,
    /// Statement & connect timeout.
    pub timeout: Duration,
    /// When `true` (default), rejects mutating DDL/DML queries before executing.
    pub enforce_read_only: bool,
}

/// Raw tabular result returned by a `SqlEngineExecutor`.
#[derive(Debug, Clone, PartialEq)]
pub struct RawSqlQueryOutput {
    /// Ordered rows projected into JSON objects (at most `max_rows + 1` to detect capping).
    pub rows: Vec<Map<String, Value>>,
    /// Ordered column names of the first row (so `scalarValue` picks column 0 deterministically).
    pub first_row_columns: Vec<String>,
}

/// Pluggable engine execution trait enabling native `sqlx` Postgres execution and
/// extensible adapters for MySQL, MSSQL, MongoDB, Redis, and Elasticsearch.
#[async_trait]
pub trait SqlEngineExecutor: Send + Sync {
    /// Runs `req` against `req.engine` and returns raw rows or a driver error string.
    async fn execute_query(&self, req: &SqlMonitorRequest) -> Result<RawSqlQueryOutput, String>;
}

/// Default production `SqlEngineExecutor` using `sqlx` for PostgreSQL and clean
/// adapter dispatch for other engines.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultSqlExecutor;

#[async_trait]
impl SqlEngineExecutor for DefaultSqlExecutor {
    async fn execute_query(&self, req: &SqlMonitorRequest) -> Result<RawSqlQueryOutput, String> {
        match req.engine {
            DatabaseEngine::Postgres => execute_postgres_query(req).await,
            other => Err(format!(
                "engine adapter for {other:?} requires an external connector driver"
            )),
        }
    }
}

/// Validates that a SQL statement is read-only (`SELECT`, `WITH`, `SHOW`, `EXPLAIN`, `VALUES`).
pub fn validate_read_only_sql(query: &str) -> Result<(), String> {
    let trimmed = strip_leading_sql_comments(query).trim();
    if trimmed.is_empty() {
        return Err("SQL query is empty".to_string());
    }
    let first_word = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if !matches!(
        first_word.as_str(),
        "SELECT" | "WITH" | "SHOW" | "EXPLAIN" | "VALUES"
    ) {
        return Err(format!(
            "mutating or non-read-only SQL statement '{first_word}' is not permitted"
        ));
    }
    let upper = trimmed.to_ascii_uppercase();
    for forbidden in [
        "INSERT ",
        "UPDATE ",
        "DELETE ",
        "DROP ",
        "ALTER ",
        "TRUNCATE ",
        "CREATE ",
        "GRANT ",
        "REVOKE ",
        "COPY ",
    ] {
        if upper.contains(forbidden) {
            return Err(format!(
                "read-only SQL check rejected keyword '{}'",
                forbidden.trim()
            ));
        }
    }
    Ok(())
}

fn strip_leading_sql_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map_or("", |(_, after)| after);
            continue;
        }
        if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |(_, after)| after);
            continue;
        }
        return s;
    }
}

/// Strips credentials, DSNs (`scheme://user:pass@host`), and `password=...` tokens from DB errors.
pub fn sanitize_db_error(raw: &str, connection_string: &str) -> String {
    let mut cleaned = raw.to_string();
    if !connection_string.is_empty() {
        cleaned = cleaned.replace(connection_string, "[REDACTED_DSN]");
    }
    // Redact URI credentials (user:pass@)
    let mut out = String::with_capacity(cleaned.len());
    let mut rest = cleaned.as_str();
    while let Some(scheme_pos) = rest.find("://") {
        out.push_str(&rest[..scheme_pos + 3]);
        rest = &rest[scheme_pos + 3..];
        let seg_end = rest
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(rest.len());
        let segment = &rest[..seg_end];
        if let Some(at_pos) = segment.rfind('@') {
            out.push_str("[REDACTED]@");
            out.push_str(&segment[at_pos + 1..]);
        } else {
            out.push_str(segment);
        }
        rest = &rest[seg_end..];
    }
    out.push_str(rest);

    // Redact key=value password tokens
    let words: Vec<String> = out
        .split_whitespace()
        .map(|tok| {
            let lower = tok.to_ascii_lowercase();
            if lower.starts_with("password=") || lower.starts_with("pwd=") {
                "password=[REDACTED]".to_string()
            } else {
                tok.to_string()
            }
        })
        .collect();
    words.join(" ")
}

/// Executes a `SqlMonitorRequest` using `executor` and builds a compact `SqlMonitorResponse`.
pub async fn run_sql_monitor<E: SqlEngineExecutor>(
    req: &SqlMonitorRequest,
    executor: &E,
) -> SqlMonitorResponse {
    run_sql_monitor_with(req, executor).await
}

/// Non-generic body of [`run_sql_monitor`]: compiled once for every executor type.
async fn run_sql_monitor_with(
    req: &SqlMonitorRequest,
    executor: &dyn SqlEngineExecutor,
) -> SqlMonitorResponse {
    let start = Instant::now();
    if req.enforce_read_only {
        if let Err(reason) = validate_read_only_sql(&req.query) {
            return SqlMonitorResponse {
                is_online: false,
                response_time_in_ms: start.elapsed().as_secs_f64() * 1000.0,
                failure_cause: reason.clone(),
                row_count: None,
                scalar_value: None,
                first_row: None,
                is_rows_capped: None,
                query_error: Some(reason),
                is_timeout: Some(false),
                probe_attempts: None,
                total_attempts: Some(1),
            };
        }
    }

    match tokio::time::timeout(req.timeout, executor.execute_query(req)).await {
        Ok(Ok(raw)) => {
            let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            let cap = req.max_rows.max(1);
            let is_capped = raw.rows.len() > cap;
            let row_count = raw.rows.len().min(cap);
            let first_row = raw.rows.first().cloned();
            let scalar_value = first_row.as_ref().and_then(|row| {
                raw.first_row_columns
                    .first()
                    .and_then(|col| row.get(col))
                    .or_else(|| row.values().next())
                    .cloned()
            });
            SqlMonitorResponse {
                is_online: true,
                response_time_in_ms: elapsed_ms,
                failure_cause: String::new(),
                row_count: Some(row_count),
                scalar_value,
                first_row,
                is_rows_capped: Some(is_capped),
                query_error: None,
                is_timeout: Some(false),
                probe_attempts: None,
                total_attempts: Some(1),
            }
        }
        Ok(Err(raw_err)) => {
            let sanitized = sanitize_db_error(&raw_err, &req.connection_string);
            SqlMonitorResponse {
                is_online: false,
                response_time_in_ms: start.elapsed().as_secs_f64() * 1000.0,
                failure_cause: sanitized.clone(),
                row_count: None,
                scalar_value: None,
                first_row: None,
                is_rows_capped: None,
                query_error: Some(sanitized),
                is_timeout: Some(false),
                probe_attempts: None,
                total_attempts: Some(1),
            }
        }
        Err(_) => {
            let msg = format!("SQL query timed out after {}ms", req.timeout.as_millis());
            SqlMonitorResponse {
                is_online: false,
                response_time_in_ms: start.elapsed().as_secs_f64() * 1000.0,
                failure_cause: msg.clone(),
                row_count: None,
                scalar_value: None,
                first_row: None,
                is_rows_capped: None,
                query_error: Some(msg),
                is_timeout: Some(true),
                probe_attempts: None,
                total_attempts: Some(1),
            }
        }
    }
}

async fn execute_postgres_query(req: &SqlMonitorRequest) -> Result<RawSqlQueryOutput, String> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(req.timeout)
        .connect(&req.connection_string)
        .await
        .map_err(|e| e.to_string())?;

    let rows = sqlx::query(&req.query)
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?;
    pool.close().await;

    let cap_plus_one = req.max_rows.max(1).saturating_add(1);
    let mut projected = Vec::with_capacity(rows.len().min(cap_plus_one));
    let mut first_row_columns = Vec::new();

    for (idx, row) in rows.into_iter().take(cap_plus_one).enumerate() {
        let mut map = Map::new();
        for (col_idx, col) in row.columns().iter().enumerate() {
            let name = col.name().to_string();
            if idx == 0 {
                first_row_columns.push(name.clone());
            }
            let val = pg_cell_to_json(&row, col_idx, col.type_info().name());
            map.insert(name, val);
        }
        projected.push(map);
    }

    Ok(RawSqlQueryOutput {
        rows: projected,
        first_row_columns,
    })
}

fn pg_cell_to_json(row: &sqlx::postgres::PgRow, idx: usize, type_name: &str) -> Value {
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
        // It parsed JSON with `JSON.parse` (see `pg_json_value`).
        "JSON" => pg_binary_cell(row, idx)
            .and_then(pg_json_value)
            .unwrap_or(Value::Null),
        // Binary JSONB is a format version byte (1) followed by the JSON text.
        "JSONB" => pg_binary_cell(row, idx)
            .and_then(|bytes| bytes.strip_prefix(&[1]))
            .and_then(pg_json_value)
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
fn pg_binary_cell(row: &sqlx::postgres::PgRow, idx: usize) -> Option<&[u8]> {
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

/// `dt` as JavaScript's `Date.prototype.toISOString()` writes it.
fn js_iso_string(dt: DateTime<Utc>) -> String {
    let year = dt.year();
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+07}")
    };
    format!("{year}-{}", dt.format("%m-%dT%H:%M:%S%.3fZ"))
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

/// A JSON cell as node-postgres parsed it and the TS probe's `coerceCell` reported it:
/// a scalar as itself, an object or array as its `JSON.stringify` text.
fn pg_json_value(text: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(text).ok()?;
    match serde_json::from_str::<Value>(text).ok()? {
        Value::Object(_) | Value::Array(_) => Some(Value::String(js_json_compact(text))),
        scalar => Some(scalar),
    }
}

/// `JSON.stringify(JSON.parse(text))` for valid JSON `text`: keys stay in order,
/// whitespace goes, and strings and numbers are written as JavaScript writes them.
/// (JavaScript also moves integer-like keys first and keeps one of repeated keys.)
fn js_json_compact(text: &str) -> String {
    let mut compact = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let token_len = match first {
            '"' => json_string_len(rest),
            '-' | '0'..='9' => rest
                .find(|c: char| !matches!(c, '-' | '+' | '.' | 'e' | 'E' | '0'..='9'))
                .unwrap_or(rest.len()),
            _ => first.len_utf8(),
        };
        let (token, tail) = rest.split_at(token_len);
        match first {
            '"' => {
                let value = serde_json::from_str::<String>(token).unwrap_or_default();
                compact.push_str(&serde_json::to_string(&value).unwrap_or_default());
            }
            '-' | '0'..='9' => {
                compact.push_str(&js_number_to_string(token.parse().unwrap_or_default()));
            }
            ' ' | '\t' | '\n' | '\r' => {}
            _ => compact.push_str(token),
        }
        rest = tail;
    }
    compact
}

/// The length of the JSON string token (quotes included) that `text` starts with.
fn json_string_len(text: &str) -> usize {
    let mut escaped = false;
    text.char_indices()
        .skip(1)
        .find(|&(_, c)| {
            let closes = c == '"' && !escaped;
            escaped = c == '\\' && !escaped;
            closes
        })
        .map_or(text.len(), |(at, _)| at + 1)
}

// ---------------------------------------------------------------------------
// DatabaseMonitor (catalog health with partial-collection semantics)
// ---------------------------------------------------------------------------

/// Definition of a catalog health metric group for `DatabaseMonitor`.
#[derive(Debug, Clone)]
pub struct CatalogMetricGroupQuery {
    /// Group identifier (e.g. `"connections"`, `"replication"`, `"locks"`, `"cache"`).
    pub group: String,
    /// Read-only catalog query returning metric name/value columns.
    pub query: String,
    /// Optional copy-pasteable GRANT remediation if permission is missing.
    pub permission_remediation: Option<String>,
}

/// Returns standard PostgreSQL catalog metric group definitions.
pub fn postgres_health_groups() -> Vec<CatalogMetricGroupQuery> {
    vec![
        CatalogMetricGroupQuery {
            group: "connections".to_string(),
            query: "SELECT count(*)::bigint AS total_connections, count(*) FILTER (WHERE state = 'active')::bigint AS active_connections FROM pg_stat_activity".to_string(),
            permission_remediation: Some("GRANT pg_read_all_stats TO monitoring_user;".to_string()),
        },
        CatalogMetricGroupQuery {
            group: "cache".to_string(),
            query: "SELECT COALESCE(sum(blks_hit), 0)::bigint AS blks_hit, COALESCE(sum(blks_read), 0)::bigint AS blks_read FROM pg_stat_database".to_string(),
            permission_remediation: Some("GRANT pg_read_all_stats TO monitoring_user;".to_string()),
        },
        CatalogMetricGroupQuery {
            group: "locks".to_string(),
            query: "SELECT count(*)::bigint AS waiting_locks FROM pg_locks WHERE NOT granted".to_string(),
            permission_remediation: Some("GRANT pg_read_all_stats TO monitoring_user;".to_string()),
        },
        CatalogMetricGroupQuery {
            group: "replication".to_string(),
            query: "SELECT COALESCE(EXTRACT(EPOCH FROM max(replay_lag)), 0)::float8 AS replication_lag_seconds FROM pg_stat_replication".to_string(),
            permission_remediation: Some("GRANT pg_read_all_stats TO monitoring_user;".to_string()),
        },
    ]
}

/// Collects database catalog health metrics across `groups`, preserving partial-collection
/// semantics (`isOnline` reflects ONLY baseline connectivity & probe query; unavailable
/// groups are recorded in `unavailableGroups` with categorized reasons & remediation).
pub async fn run_database_health_monitor<E: SqlEngineExecutor>(
    engine: DatabaseEngine,
    connection_string: &str,
    groups: &[CatalogMetricGroupQuery],
    timeout: Duration,
    executor: &E,
) -> DatabaseMonitorResponse {
    run_database_health_monitor_with(engine, connection_string, groups, timeout, executor).await
}

/// Non-generic body of [`run_database_health_monitor`]: compiled once for every executor type.
async fn run_database_health_monitor_with(
    engine: DatabaseEngine,
    connection_string: &str,
    groups: &[CatalogMetricGroupQuery],
    timeout: Duration,
    executor: &dyn SqlEngineExecutor,
) -> DatabaseMonitorResponse {
    let start = Instant::now();
    let baseline_query = match engine {
        DatabaseEngine::Postgres => "SELECT version() AS version",
        DatabaseEngine::Mysql => "SELECT VERSION() AS version",
        DatabaseEngine::Mssql => "SELECT @@VERSION AS version",
        _ => "SELECT 1 AS version",
    };

    let baseline_req = SqlMonitorRequest {
        engine,
        connection_string: connection_string.to_string(),
        query: baseline_query.to_string(),
        max_rows: 1,
        timeout,
        enforce_read_only: false,
    };

    let engine_version =
        match tokio::time::timeout(timeout, executor.execute_query(&baseline_req)).await {
            Ok(Ok(out)) => out
                .rows
                .first()
                .and_then(|r| r.get("version").or_else(|| r.values().next()))
                .and_then(Value::as_str)
                .map(ToString::to_string),
            Ok(Err(raw_err)) => {
                let clean = sanitize_db_error(&raw_err, connection_string);
                return DatabaseMonitorResponse {
                    is_online: false,
                    response_time_in_ms: start.elapsed().as_secs_f64() * 1000.0,
                    failure_cause: clean.clone(),
                    metrics: BTreeMap::new(),
                    collected_groups: Vec::new(),
                    unavailable_groups: Vec::new(),
                    engine_version: None,
                    engine_platform: None,
                    connection_error: Some(clean),
                    is_timeout: Some(false),
                    probe_attempts: None,
                    total_attempts: Some(1),
                };
            }
            Err(_) => {
                let msg = format!(
                    "database connection timed out after {}ms",
                    timeout.as_millis()
                );
                return DatabaseMonitorResponse {
                    is_online: false,
                    response_time_in_ms: start.elapsed().as_secs_f64() * 1000.0,
                    failure_cause: msg.clone(),
                    metrics: BTreeMap::new(),
                    collected_groups: Vec::new(),
                    unavailable_groups: Vec::new(),
                    engine_version: None,
                    engine_platform: None,
                    connection_error: Some(msg),
                    is_timeout: Some(true),
                    probe_attempts: None,
                    total_attempts: Some(1),
                };
            }
        };

    let baseline_ms = start.elapsed().as_secs_f64() * 1000.0;
    let mut metrics = BTreeMap::new();
    let mut collected_groups = Vec::new();
    let mut unavailable_groups = Vec::new();

    for grp in groups {
        let req = SqlMonitorRequest {
            engine,
            connection_string: connection_string.to_string(),
            query: grp.query.clone(),
            max_rows: 10,
            timeout,
            enforce_read_only: true,
        };
        match tokio::time::timeout(timeout, executor.execute_query(&req)).await {
            Ok(Ok(out)) => {
                let mut produced = false;
                if let Some(first) = out.rows.first() {
                    for (k, v) in first {
                        if let Some(num) = value_as_f64(v) {
                            metrics.insert(format!("{}.{k}", grp.group), num);
                            produced = true;
                        }
                    }
                }
                if produced {
                    collected_groups.push(grp.group.clone());
                } else {
                    unavailable_groups.push(DatabaseMetricGroupStatus {
                        group: grp.group.clone(),
                        reason: DatabaseMetricGroupUnavailableReason::NotSupportedByEngine,
                        message: "catalog view returned no numeric metrics".to_string(),
                        remediation: None,
                    });
                }
            }
            Ok(Err(raw_err)) => {
                let clean = sanitize_db_error(&raw_err, connection_string);
                let (reason, remediation) =
                    classify_group_error(&clean, &grp.permission_remediation);
                unavailable_groups.push(DatabaseMetricGroupStatus {
                    group: grp.group.clone(),
                    reason,
                    message: clean,
                    remediation,
                });
            }
            Err(_) => {
                unavailable_groups.push(DatabaseMetricGroupStatus {
                    group: grp.group.clone(),
                    reason: DatabaseMetricGroupUnavailableReason::Timeout,
                    message: format!("metric group '{}' timed out", grp.group),
                    remediation: None,
                });
            }
        }
    }

    let engine_platform = engine_version.as_deref().and_then(|v| {
        if v.contains("Azure SQL") {
            Some("Azure SQL Database".to_string())
        } else if engine == DatabaseEngine::Mssql {
            Some("SQL Server".to_string())
        } else {
            None
        }
    });

    DatabaseMonitorResponse {
        is_online: true,
        response_time_in_ms: baseline_ms,
        failure_cause: String::new(),
        metrics,
        collected_groups,
        unavailable_groups,
        engine_version,
        engine_platform,
        connection_error: None,
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
    }
}

fn value_as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn classify_group_error(
    clean_err: &str,
    remediation: &Option<String>,
) -> (DatabaseMetricGroupUnavailableReason, Option<String>) {
    let lower = clean_err.to_ascii_lowercase();
    if lower.contains("permission denied")
        || lower.contains("access denied")
        || lower.contains("insufficient privilege")
        || lower.contains("view server state")
    {
        return (
            DatabaseMetricGroupUnavailableReason::MissingPermission,
            remediation.clone(),
        );
    }
    if lower.contains("does not exist")
        || lower.contains("unknown table")
        || lower.contains("not supported")
    {
        return (
            DatabaseMetricGroupUnavailableReason::NotSupportedByEngine,
            None,
        );
    }
    (DatabaseMetricGroupUnavailableReason::Error, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct FakeSqlExecutor;

    #[async_trait]
    impl SqlEngineExecutor for FakeSqlExecutor {
        async fn execute_query(
            &self,
            req: &SqlMonitorRequest,
        ) -> Result<RawSqlQueryOutput, String> {
            if req.query.contains("SLEEP_TIMEOUT") {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if req.query.contains("FAIL_CONN") {
                return Err(format!(
                    "connection failed to {} password=supersecret",
                    req.connection_string
                ));
            }
            if req.query.contains("version()") {
                let mut m = Map::new();
                m.insert("version".to_string(), json!("PostgreSQL 16.4"));
                return Ok(RawSqlQueryOutput {
                    rows: vec![m],
                    first_row_columns: vec!["version".to_string()],
                });
            }
            if req.query.contains("pg_stat_activity") {
                let mut m = Map::new();
                m.insert("total_connections".to_string(), json!(42));
                m.insert("active_connections".to_string(), json!(7));
                return Ok(RawSqlQueryOutput {
                    rows: vec![m],
                    first_row_columns: vec!["total_connections".to_string()],
                });
            }
            if req.query.contains("pg_stat_replication") {
                return Err("ERROR: permission denied for view pg_stat_replication".to_string());
            }
            if req.query.contains("pg_locks") {
                return Err("ERROR: relation pg_locks does not exist".to_string());
            }
            // Return 3 rows to test max_rows capping at 2
            let mut rows = Vec::new();
            for i in 1..=3 {
                let mut m = Map::new();
                m.insert("cnt".to_string(), json!(i * 10));
                m.insert("label".to_string(), json!(format!("row-{i}")));
                rows.push(m);
            }
            Ok(RawSqlQueryOutput {
                rows,
                first_row_columns: vec!["cnt".to_string(), "label".to_string()],
            })
        }
    }

    /// Driver that answers every query with one single-column row and does not report
    /// the column order (`first_row_columns` is empty).
    struct StaticRowExecutor {
        column: &'static str,
        value: Value,
    }

    #[async_trait]
    impl SqlEngineExecutor for StaticRowExecutor {
        async fn execute_query(
            &self,
            _req: &SqlMonitorRequest,
        ) -> Result<RawSqlQueryOutput, String> {
            let mut row = Map::new();
            row.insert(self.column.to_string(), self.value.clone());
            Ok(RawSqlQueryOutput {
                rows: vec![row],
                first_row_columns: Vec::new(),
            })
        }
    }

    fn sql_request(query: &str, connection_string: &str) -> SqlMonitorRequest {
        SqlMonitorRequest {
            engine: DatabaseEngine::Postgres,
            connection_string: connection_string.to_string(),
            query: query.to_string(),
            max_rows: 10,
            timeout: Duration::from_secs(5),
            enforce_read_only: true,
        }
    }

    #[tokio::test]
    async fn sql_monitor_read_only_guard_sanitization_and_capping() {
        assert_eq!(
            DatabaseEngine::parse("postgresql"),
            Some(DatabaseEngine::Postgres)
        );
        assert_eq!(
            DatabaseEngine::parse("mariadb"),
            Some(DatabaseEngine::Mysql)
        );
        assert_eq!(
            DatabaseEngine::parse("sqlserver"),
            Some(DatabaseEngine::Mssql)
        );
        assert_eq!(
            DatabaseEngine::parse("mongodb"),
            Some(DatabaseEngine::Mongodb)
        );
        assert_eq!(DatabaseEngine::parse("valkey"), Some(DatabaseEngine::Redis));
        assert_eq!(
            DatabaseEngine::parse("opensearch"),
            Some(DatabaseEngine::Elasticsearch)
        );
        assert_eq!(DatabaseEngine::parse("unknown"), None);

        assert!(validate_read_only_sql("-- leading comment\n/* block */ SELECT 1").is_ok());
        assert!(validate_read_only_sql("DELETE FROM users").is_err());
        assert!(validate_read_only_sql("WITH x AS (UPDATE t SET a=1) SELECT * FROM x").is_err());
        assert!(validate_read_only_sql("   ").is_err());

        let clean = sanitize_db_error(
            "failed connecting to postgres://admin:s3cr3t@db.internal:5432/prod password=abc",
            "postgres://admin:s3cr3t@db.internal:5432/prod",
        );
        assert!(!clean.contains("s3cr3t"));
        assert!(!clean.contains("password=abc"));

        let dsn = "postgres://user:topsecret@127.0.0.1:5432/app";
        // Success with capping (3 rows returned, max_rows = 2)
        let ok = run_sql_monitor(
            &SqlMonitorRequest {
                engine: DatabaseEngine::Postgres,
                connection_string: dsn.to_string(),
                query: "SELECT cnt, label FROM metrics".to_string(),
                max_rows: 2,
                timeout: Duration::from_secs(2),
                enforce_read_only: true,
            },
            &FakeSqlExecutor,
        )
        .await;
        assert!(ok.is_online);
        assert_eq!(ok.row_count, Some(2));
        assert_eq!(ok.is_rows_capped, Some(true));
        assert_eq!(ok.scalar_value, Some(json!(10)));
        assert!(ok.first_row.is_some());

        // Read-only rejection
        let blocked = run_sql_monitor(
            &SqlMonitorRequest {
                engine: DatabaseEngine::Postgres,
                connection_string: dsn.to_string(),
                query: "DROP TABLE users".to_string(),
                max_rows: 10,
                timeout: Duration::from_secs(2),
                enforce_read_only: true,
            },
            &FakeSqlExecutor,
        )
        .await;
        assert!(!blocked.is_online);
        assert!(blocked.query_error.is_some());

        // Driver error sanitized of DSN & password
        let err_res = run_sql_monitor(
            &SqlMonitorRequest {
                engine: DatabaseEngine::Postgres,
                connection_string: dsn.to_string(),
                query: "SELECT FAIL_CONN".to_string(),
                max_rows: 10,
                timeout: Duration::from_secs(2),
                enforce_read_only: true,
            },
            &FakeSqlExecutor,
        )
        .await;
        assert!(!err_res.is_online);
        assert!(!err_res.failure_cause.contains("topsecret"));
        assert!(!err_res.failure_cause.contains("supersecret"));

        // Timeout
        let to_res = run_sql_monitor(
            &SqlMonitorRequest {
                engine: DatabaseEngine::Postgres,
                connection_string: dsn.to_string(),
                query: "SELECT SLEEP_TIMEOUT".to_string(),
                max_rows: 10,
                timeout: Duration::from_millis(25),
                enforce_read_only: true,
            },
            &FakeSqlExecutor,
        )
        .await;
        assert!(!to_res.is_online);
        assert_eq!(to_res.is_timeout, Some(true));

        // DefaultSqlExecutor dispatches unsupported non-PG engines cleanly
        let non_pg = run_sql_monitor(
            &SqlMonitorRequest {
                engine: DatabaseEngine::Redis,
                connection_string: "redis://127.0.0.1:6379".to_string(),
                query: "SELECT 1".to_string(),
                max_rows: 10,
                timeout: Duration::from_secs(1),
                enforce_read_only: true,
            },
            &DefaultSqlExecutor,
        )
        .await;
        assert!(!non_pg.is_online);
    }

    #[test]
    fn sanitize_db_error_without_connection_string_keeps_the_message() {
        // An empty DSN must not be "redacted" (replacing "" would interleave the marker
        // between every character of the message).
        assert_eq!(
            sanitize_db_error("connection refused (os error 111)", ""),
            "connection refused (os error 111)"
        );
    }

    #[tokio::test]
    async fn sql_monitor_runs_mutating_queries_when_read_only_guard_is_disabled() {
        let mut req = sql_request(
            "DELETE FROM sessions WHERE expired RETURNING id",
            "postgres://u@127.0.0.1/app",
        );
        req.enforce_read_only = false;
        let res = run_sql_monitor(&req, &FakeSqlExecutor).await;
        assert!(res.is_online);
        assert_eq!(res.row_count, Some(3));
        assert_eq!(res.is_rows_capped, Some(false));
        assert_eq!(res.query_error, None);
    }

    #[tokio::test]
    async fn sql_monitor_scalar_falls_back_to_first_value_without_column_order() {
        let res = run_sql_monitor(
            &sql_request(
                "SELECT count(*) AS total FROM jobs",
                "postgres://u@127.0.0.1/app",
            ),
            &StaticRowExecutor {
                column: "total",
                value: json!(17),
            },
        )
        .await;
        assert!(res.is_online);
        assert_eq!(res.row_count, Some(1));
        assert_eq!(res.scalar_value, Some(json!(17)));
    }

    // -- Fake PostgreSQL server (wire protocol v3) for the native sqlx executor ----------

    /// Frames one backend message: type byte, big-endian length (including itself), body.
    fn pg_message(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        out.extend_from_slice(&(body.len() as i32 + 4).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    fn pg_ready_for_query() -> Vec<u8> {
        pg_message(b'Z', b"I")
    }

    /// AuthenticationOk + BackendKeyData + ReadyForQuery.
    fn pg_startup_ok() -> Vec<u8> {
        [
            pg_message(b'R', &0i32.to_be_bytes()),
            pg_message(b'K', &[0, 0, 0, 7, 0, 0, 0, 9]),
            pg_ready_for_query(),
        ]
        .concat()
    }

    /// ErrorResponse carrying a severity, SQLSTATE code and message.
    fn pg_error(severity: &str, code: &str, message: &str) -> Vec<u8> {
        let mut body = Vec::new();
        for (field, value) in [
            (b'S', severity),
            (b'V', severity),
            (b'C', code),
            (b'M', message),
        ] {
            body.push(field);
            body.extend_from_slice(value.as_bytes());
            body.push(0);
        }
        body.push(0);
        pg_message(b'E', &body)
    }

    /// RowDescription for `(column name, type OID)` pairs.
    fn pg_row_description(columns: &[(&str, u32)]) -> Vec<u8> {
        let mut body = (columns.len() as i16).to_be_bytes().to_vec();
        for (name, type_oid) in columns {
            body.extend_from_slice(name.as_bytes());
            body.push(0);
            body.extend_from_slice(&0u32.to_be_bytes()); // table OID
            body.extend_from_slice(&0i16.to_be_bytes()); // column attribute number
            body.extend_from_slice(&type_oid.to_be_bytes());
            body.extend_from_slice(&(-1i16).to_be_bytes()); // type size
            body.extend_from_slice(&(-1i32).to_be_bytes()); // type modifier
            body.extend_from_slice(&0i16.to_be_bytes()); // format code
        }
        pg_message(b'T', &body)
    }

    /// DataRow of binary-format cells (`None` is SQL NULL).
    fn pg_data_row(cells: &[Option<Vec<u8>>]) -> Vec<u8> {
        let mut body = (cells.len() as i16).to_be_bytes().to_vec();
        for cell in cells {
            match cell {
                Some(bytes) => {
                    body.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                    body.extend_from_slice(bytes);
                }
                None => body.extend_from_slice(&(-1i32).to_be_bytes()),
            }
        }
        pg_message(b'D', &body)
    }

    /// Replies to the extended-query flow (Parse/Describe/Bind/Execute/Close/Sync) of a
    /// SELECT returning `rows`.
    fn pg_select_replies(
        columns: &[(&str, u32)],
        rows: &[Vec<Option<Vec<u8>>>],
    ) -> Vec<(u8, Vec<u8>)> {
        let mut execute = Vec::new();
        for row in rows {
            execute.extend(pg_data_row(row));
        }
        execute.extend(pg_message(
            b'C',
            format!("SELECT {}\0", rows.len()).as_bytes(),
        ));
        vec![
            (b'P', pg_message(b'1', &[])),
            (
                b'D',
                [
                    pg_message(b't', &0i16.to_be_bytes()),
                    pg_row_description(columns),
                ]
                .concat(),
            ),
            (b'B', pg_message(b'2', &[])),
            (b'E', execute),
            (b'C', pg_message(b'3', &[])),
            (b'S', pg_ready_for_query()),
        ]
    }

    /// Serves one client: answers its StartupMessage with `startup_reply`, then every
    /// frontend message with the reply registered for its type byte, until the client
    /// sends Terminate or disconnects. Returns the frontend message types received.
    async fn serve_fake_postgres(
        listener: TcpListener,
        startup_reply: Vec<u8>,
        replies: Vec<(u8, Vec<u8>)>,
    ) -> std::io::Result<Vec<u8>> {
        let (mut sock, _) = listener.accept().await?;
        let startup_len = sock.read_u32().await? as usize;
        let mut startup = vec![0u8; startup_len - 4];
        sock.read_exact(&mut startup).await?;
        sock.write_all(&startup_reply).await?;
        let mut received = Vec::new();
        let mut tag = [0u8; 1];
        while sock.read(&mut tag).await? == 1 && tag[0] != b'X' {
            let len = sock.read_u32().await? as usize;
            let mut body = vec![0u8; len - 4];
            sock.read_exact(&mut body).await?;
            received.push(tag[0]);
            for (_, reply) in replies.iter().filter(|(t, _)| *t == tag[0]) {
                sock.write_all(reply).await?;
            }
        }
        Ok(received)
    }

    /// Starts the fake server and returns its task plus a DSN pointing at it.
    async fn start_fake_postgres(
        startup_reply: Vec<u8>,
        replies: Vec<(u8, Vec<u8>)>,
    ) -> std::io::Result<(tokio::task::JoinHandle<std::io::Result<Vec<u8>>>, String)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let dsn = format!(
            "postgres://monitor:hunter2@{}/app?sslmode=disable",
            listener.local_addr()?
        );
        let server = tokio::spawn(serve_fake_postgres(listener, startup_reply, replies));
        Ok((server, dsn))
    }

    #[tokio::test]
    async fn postgres_executor_projects_typed_columns_and_caps_rows(
    ) -> Result<(), Box<dyn std::error::Error>> {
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
        ];
        let row = |connections: i32| {
            vec![
                Some(vec![1]),
                Some(3i16.to_be_bytes().to_vec()),
                Some(connections.to_be_bytes().to_vec()),
                Some(9_000_000_000i64.to_be_bytes().to_vec()),
                Some(1.5f32.to_be_bytes().to_vec()),
                Some(2.25f64.to_be_bytes().to_vec()),
                Some(b"primary".to_vec()),
                None,
                Some(f32::NAN.to_be_bytes().to_vec()),
            ]
        };
        let rows = [row(42), row(43), row(44)];
        let (server, dsn) =
            start_fake_postgres(pg_startup_ok(), pg_select_replies(&columns, &rows)).await?;

        let mut req = sql_request("SELECT * FROM health", &dsn);
        req.max_rows = 1;
        let res = run_sql_monitor(&req, &DefaultSqlExecutor).await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.row_count, Some(1));
        assert_eq!(res.is_rows_capped, Some(true));
        // scalarValue is the first column in database order, not alphabetical order.
        assert_eq!(res.scalar_value, Some(json!(true)));
        assert_eq!(
            res.first_row.map(Value::Object),
            Some(json!({
                "healthy": true,
                "replicas": 3,
                "connections": 42,
                "bytes": "9000000000",
                "load": 1.5,
                "lag_seconds": 2.25,
                "role": "primary",
                "note": null,
                "drift": null,
            }))
        );
        let received = tokio::time::timeout(Duration::from_secs(10), server).await???;
        // The query went through Parse/Bind (a prepared statement), so PostgreSQL itself
        // refuses to run multiple statements smuggled past the read-only guard.
        assert!(received.contains(&b'P'));
        assert!(received.contains(&b'B'));
        Ok(())
    }

    // The bytes below are what PostgreSQL 15 sends for each value, from
    // `encode(<type>_send(value), 'hex')`.

    #[tokio::test]
    async fn postgres_executor_reports_cells_the_way_the_ts_probe_did(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let columns = [
            ("amount", 1700),   // NUMERIC 123.4500
            ("at", 1184),       // TIMESTAMPTZ '2024-01-15 10:30:00.123456+00'
            ("local_at", 1114), // TIMESTAMP '2024-01-15 10:30:00.5'
            ("day", 1082),      // DATE '2024-01-15'
            ("opens", 1083),    // TIME '10:30:00.5'
            ("opens_tz", 1266), // TIMETZ '10:30:00+05:30'
            ("id", 2950),       // UUID
            ("doc", 3802),      // JSONB
            ("raw_doc", 114),   // JSON
            ("rel", 26),        // OID
            ("blob", 17),       // BYTEA
            ("missing", 2950),  // UUID (NULL)
        ];
        let mut row = Vec::new();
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
        let (server, dsn) =
            start_fake_postgres(pg_startup_ok(), pg_select_replies(&columns, &[row])).await?;

        let res = run_sql_monitor(
            &sql_request("SELECT * FROM cells", &dsn),
            &DefaultSqlExecutor,
        )
        .await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.scalar_value, Some(json!("123.4500")));
        assert_eq!(
            res.first_row.map(Value::Object),
            Some(json!({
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
            }))
        );
        tokio::time::timeout(Duration::from_secs(10), server).await???;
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

    #[test]
    fn json_cells_read_as_the_ts_probe_reported_them() {
        // JSON.parse, then coerceCell: objects and arrays become their JSON.stringify
        // text, as Node v26 writes it.
        assert_eq!(
            pg_json_value(
                br#"{"s": "\u00e9\/\n", "n": -0.0, "e": 1E3, "big": 1e21, "small": 0.0000001}"#
            ),
            Some(json!(
                r#"{"s":"é/\n","n":0,"e":1000,"big":1e+21,"small":1e-7}"#
            ))
        );
        assert_eq!(pg_json_value(b"[ ]"), Some(json!("[]")));
        assert_eq!(pg_json_value(b"42"), Some(json!(42)));
        assert_eq!(pg_json_value(br#""text""#), Some(json!("text")));
        assert_eq!(pg_json_value(b"null"), Some(Value::Null));
        assert_eq!(pg_json_value(b"{"), None);
        assert_eq!(pg_json_value(&[0xff]), None);
    }

    #[tokio::test]
    async fn postgres_executor_reports_query_errors() -> Result<(), Box<dyn std::error::Error>> {
        let (server, dsn) = start_fake_postgres(
            pg_startup_ok(),
            vec![
                (
                    b'P',
                    pg_error(
                        "ERROR",
                        "42P01",
                        "relation \"missing_table\" does not exist",
                    ),
                ),
                (b'S', pg_ready_for_query()),
            ],
        )
        .await?;

        let res = run_sql_monitor(
            &sql_request("SELECT * FROM missing_table", &dsn),
            &DefaultSqlExecutor,
        )
        .await;

        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(false));
        assert!(
            res.failure_cause
                .contains("relation \"missing_table\" does not exist"),
            "{}",
            res.failure_cause
        );
        assert_eq!(res.query_error.as_deref(), Some(res.failure_cause.as_str()));
        let received = tokio::time::timeout(Duration::from_secs(10), server).await???;
        assert!(received.contains(&b'P'));
        Ok(())
    }

    #[tokio::test]
    async fn postgres_executor_reports_authentication_failures_without_credentials(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (server, dsn) = start_fake_postgres(
            pg_error(
                "FATAL",
                "28P01",
                "password authentication failed for user \"monitor\"",
            ),
            Vec::new(),
        )
        .await?;

        let res = run_sql_monitor(&sql_request("SELECT 1", &dsn), &DefaultSqlExecutor).await;

        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(false));
        assert!(
            res.failure_cause
                .contains("password authentication failed for user \"monitor\""),
            "{}",
            res.failure_cause
        );
        assert!(!res.failure_cause.contains("hunter2"));
        let received = tokio::time::timeout(Duration::from_secs(10), server).await???;
        assert!(received.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn database_health_monitor_partial_collection_semantics(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let groups = postgres_health_groups();
        let res = run_database_health_monitor(
            DatabaseEngine::Postgres,
            "postgres://mon:secret@127.0.0.1:5432/db",
            &groups,
            Duration::from_secs(2),
            &FakeSqlExecutor,
        )
        .await;

        // Baseline succeeded -> is_online MUST remain true despite unavailable groups!
        assert!(res.is_online);
        assert_eq!(res.engine_version.as_deref(), Some("PostgreSQL 16.4"));
        assert!(res.collected_groups.contains(&"connections".to_string()));
        assert_eq!(
            res.metrics.get("connections.total_connections"),
            Some(&42.0)
        );

        // MissingPermission group includes copy-pasteable GRANT remediation
        let repl = res
            .unavailable_groups
            .iter()
            .find(|g| g.group == "replication")
            .ok_or("replication group should be unavailable")?;
        assert_eq!(
            repl.reason,
            DatabaseMetricGroupUnavailableReason::MissingPermission
        );
        assert!(repl
            .remediation
            .as_deref()
            .is_some_and(|s| s.contains("GRANT pg_read_all_stats")));

        // NotSupportedByEngine group classified cleanly
        let locks = res.unavailable_groups.iter().find(|g| g.group == "locks");
        assert!(locks.is_some_and(|l| {
            l.reason == DatabaseMetricGroupUnavailableReason::NotSupportedByEngine
        }));

        // Baseline connection failure & timeout & Azure SQL platform & group timeout/empty/generic error
        struct EdgeSqlExecutor;
        #[async_trait]
        impl SqlEngineExecutor for EdgeSqlExecutor {
            async fn execute_query(
                &self,
                req: &SqlMonitorRequest,
            ) -> Result<RawSqlQueryOutput, String> {
                if req.connection_string.contains("FAIL_BASE") {
                    return Err("FATAL: password authentication failed".to_string());
                }
                if req.connection_string.contains("SLOW_BASE") {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                if req.query.contains("@@VERSION") {
                    let mut m = Map::new();
                    m.insert(
                        "version".to_string(),
                        json!("Microsoft Azure SQL Database 12.0"),
                    );
                    return Ok(RawSqlQueryOutput {
                        rows: vec![m],
                        first_row_columns: vec!["version".to_string()],
                    });
                }
                if req.query.contains("SLOW_GRP") {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                if req.query.contains("EMPTY_GRP") {
                    return Ok(RawSqlQueryOutput {
                        rows: Vec::new(),
                        first_row_columns: Vec::new(),
                    });
                }
                if req.query.contains("ERR_GRP") {
                    return Err("unexpected io failure".to_string());
                }
                let mut m = Map::new();
                m.insert("val".to_string(), json!("12.5"));
                Ok(RawSqlQueryOutput {
                    rows: vec![m],
                    first_row_columns: vec!["val".to_string()],
                })
            }
        }

        let fail_base = run_database_health_monitor(
            DatabaseEngine::Mysql,
            "mysql://FAIL_BASE",
            &[],
            Duration::from_secs(1),
            &EdgeSqlExecutor,
        )
        .await;
        assert!(!fail_base.is_online);
        assert!(fail_base.connection_error.is_some());

        let slow_base = run_database_health_monitor(
            DatabaseEngine::Postgres,
            "postgres://SLOW_BASE",
            &[],
            Duration::from_millis(20),
            &EdgeSqlExecutor,
        )
        .await;
        assert!(!slow_base.is_online);
        assert_eq!(slow_base.is_timeout, Some(true));

        let edge_groups = vec![
            CatalogMetricGroupQuery {
                group: "ok_str".to_string(),
                query: "SELECT '12.5' AS val".to_string(),
                permission_remediation: None,
            },
            CatalogMetricGroupQuery {
                group: "empty".to_string(),
                query: "SELECT EMPTY_GRP".to_string(),
                permission_remediation: None,
            },
            CatalogMetricGroupQuery {
                group: "err".to_string(),
                query: "SELECT ERR_GRP".to_string(),
                permission_remediation: None,
            },
            CatalogMetricGroupQuery {
                group: "slow".to_string(),
                query: "SELECT SLOW_GRP".to_string(),
                permission_remediation: None,
            },
        ];
        let azure = run_database_health_monitor(
            DatabaseEngine::Mssql,
            "mssql://ok",
            &edge_groups,
            Duration::from_millis(40),
            &EdgeSqlExecutor,
        )
        .await;
        assert!(azure.is_online);
        assert_eq!(azure.engine_platform.as_deref(), Some("Azure SQL Database"));
        assert_eq!(azure.metrics.get("ok_str.val"), Some(&12.5));
        assert_eq!(azure.unavailable_groups.len(), 3);

        // sanitize_db_error with embedded URI credentials, credential-free URI, and password/pwd tokens
        let s1 = sanitize_db_error(
            "failed connecting to postgres://admin:s3cr3t@db.internal:5432/prod and http://noauth.test password=abc pwd=xyz",
            "other-dsn",
        );
        assert!(s1.contains("postgres://[REDACTED]@db.internal:5432/prod"));
        assert!(s1.contains("http://noauth.test"));
        assert!(!s1.contains("s3cr3t"));
        assert!(!s1.contains("abc"));
        assert!(!s1.contains("xyz"));
        Ok(())
    }

    #[tokio::test]
    async fn health_monitor_reads_engine_version_from_first_column_when_unnamed() {
        let res = run_database_health_monitor(
            DatabaseEngine::Postgres,
            "postgres://mon@127.0.0.1/db",
            &[],
            Duration::from_secs(1),
            &StaticRowExecutor {
                column: "server_version",
                value: json!("PostgreSQL 15.6"),
            },
        )
        .await;
        assert!(res.is_online);
        assert_eq!(res.engine_version.as_deref(), Some("PostgreSQL 15.6"));
        assert_eq!(res.engine_platform, None);
    }

    #[tokio::test]
    async fn health_monitor_labels_on_premises_mssql_as_sql_server() {
        let res = run_database_health_monitor(
            DatabaseEngine::Mssql,
            "mssql://mon@127.0.0.1/db",
            &[],
            Duration::from_secs(1),
            &StaticRowExecutor {
                column: "version",
                value: json!("Microsoft SQL Server 2022 (RTM) - 16.0.1000.6 (X64)"),
            },
        )
        .await;
        assert!(res.is_online);
        assert_eq!(res.engine_platform.as_deref(), Some("SQL Server"));
    }

    #[tokio::test]
    async fn health_monitor_reports_groups_without_numeric_values_as_not_supported() {
        let res = run_database_health_monitor(
            DatabaseEngine::Postgres,
            "postgres://mon@127.0.0.1/db",
            &[CatalogMetricGroupQuery {
                group: "recovery".to_string(),
                query: "SELECT pg_is_in_recovery() AS in_recovery".to_string(),
                permission_remediation: None,
            }],
            Duration::from_secs(1),
            &StaticRowExecutor {
                column: "in_recovery",
                value: json!(false),
            },
        )
        .await;
        assert!(res.is_online);
        // A non-string baseline value is not a version.
        assert_eq!(res.engine_version, None);
        assert!(res.metrics.is_empty());
        assert!(res.collected_groups.is_empty());
        assert_eq!(
            res.unavailable_groups,
            vec![DatabaseMetricGroupStatus {
                group: "recovery".to_string(),
                reason: DatabaseMetricGroupUnavailableReason::NotSupportedByEngine,
                message: "catalog view returned no numeric metrics".to_string(),
                remediation: None,
            }]
        );
    }
}
