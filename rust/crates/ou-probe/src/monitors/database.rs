//! SQL query monitor (`SqlMonitor`) and Database Health catalog monitor (`DatabaseMonitor`).
//!
//! - `SqlMonitor`: read-only SQL guard, credential/DSN error sanitizer, compact projection
//!   (`rowCount`, `scalarValue`, `firstRow`, `isRowsCapped`) backed by `sqlx` for PostgreSQL
//!   plus an extensible `SqlEngineDispatcher` trait for MySQL, MSSQL, MongoDB, Redis, and Elasticsearch.
//! - `DatabaseMonitor`: partial-collection catalog health collector returning `metrics`,
//!   `collectedGroups`, and `unavailableGroups` (with `MissingPermission`, `NotSupportedByEngine`,
//!   `Timeout`, `Error` and copy-pasteable `remediation` GRANTs).

use crate::wire::{
    DatabaseMetricGroupStatus, DatabaseMetricGroupUnavailableReason, DatabaseMonitorResponse,
    SqlMonitorResponse,
};
use async_trait::async_trait;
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
        "INT8" => row
            .try_get::<Option<i64>, _>(idx)
            .ok()
            .flatten()
            .map_or(Value::Null, |v| Value::Number(v.into())),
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
        _ => row
            .try_get::<Option<String>, _>(idx)
            .ok()
            .flatten()
            .map_or(Value::Null, Value::String),
    }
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

    #[tokio::test]
    async fn database_health_monitor_partial_collection_semantics() {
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
            .find(|g| g.group == "replication");
        assert!(repl.is_some());
        if let Some(r) = repl {
            assert_eq!(
                r.reason,
                DatabaseMetricGroupUnavailableReason::MissingPermission
            );
            assert!(r
                .remediation
                .as_deref()
                .is_some_and(|s| s.contains("GRANT pg_read_all_stats")));
        }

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

        // Live Postgres closed port fails cleanly through DefaultSqlExecutor
        let pg_err = run_sql_monitor(
            &SqlMonitorRequest {
                engine: DatabaseEngine::Postgres,
                connection_string: "postgres://u:p@127.0.0.1:1/db".to_string(),
                query: "SELECT 1".to_string(),
                max_rows: 10,
                timeout: Duration::from_millis(200),
                enforce_read_only: true,
            },
            &DefaultSqlExecutor,
        )
        .await;
        assert!(!pg_err.is_online);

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
    }
}
