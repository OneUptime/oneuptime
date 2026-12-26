//! The live OneUptime Health dashboards of the Enterprise Admin Dashboard
//! (`ee/Server/AdminHealth/HealthDashboards.ts`) and the probes they read
//! (`App/API/AdminHealthProbes.ts`), answered field by field as Node answered
//! them to the pages that parse them (`ee/AdminDashboard/Health/*.tsx`).
//!
//! The Rust server keeps its background jobs in PostgreSQL, not in BullMQ:
//! a queue's counts are read from `ou_jobs`, its failed jobs from
//! `ou_job_dead_letters` with what each kept of its attempts (its errors and
//! their causes, its log, its options: [`ou_jobs::JobFailure`]), and the
//! workers that take its jobs from the heartbeats in `ou_cron_leases`
//! ([`PgJobQueue::queue_liveness`]). A read that fails says so - a queue
//! answers `error: true` and why, a route answers an error - and never
//! passes for an empty list. No Valkey holds a queue here (the server reads
//! no `VALKEY_QUEUE_*` setting), so no `queueRedis` is answered beside the
//! cache's Valkey: Node answered none either where the queues had no Valkey
//! of their own.
//!
//! ClickHouse's dashboards are in [`crate::admin_health_clickhouse`], the
//! query console in [`crate::admin_query_console`].

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use fred::interfaces::ClientLike;
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::ValkeyCacheBackend;
use ou_jobs::{
    queue_of, DeadLetter, JobError, PgJobQueue, QueueLivenessSnapshot, OVERDUE_SCHEDULED_JOB_AFTER,
    QUEUE_OF_SQL,
};
use ou_workers::queues::ALL_QUEUES;
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// The failed jobs the drill-in of one queue lists (`MAX_FAILED_JOBS_PER_QUEUE`).
pub const MAX_FAILED_JOBS_PER_QUEUE: i64 = 25;
const MAX_FAILED_REASON_LENGTH: usize = 2000;
/// How much of a failed job's stack trace is answered (`MAX_STACK_TRACE_LENGTH`).
const MAX_STACK_TRACE_LENGTH: usize = 8000;
/// How many of a failed job's log lines are answered, the last (`MAX_JOB_LOG_LINES`).
const MAX_JOB_LOG_LINES: usize = 200;
/// How much of one log line is answered (`MAX_JOB_LOG_LINE_LENGTH`).
const MAX_JOB_LOG_LINE_LENGTH: usize = 2000;
const MAX_JOB_VALUE_BYTES: usize = 32768;
/// A queue with this many failures or more in the last 15 minutes is failing now
/// (`QUEUE_JOB_FAILURES_FAILING_COUNT`).
pub const QUEUE_JOB_FAILURES_FAILING_COUNT: u64 = 10;
const QUEUE_JOB_NAME_MAX_LENGTH: usize = 120;
const QUEUE_JOB_NAME_ID_MARK: &str = "<id>";

/// The queues the dashboards report on, in Node's `SUPPORT_QUEUE_NAMES` order.
pub fn support_queue_names() -> Vec<&'static str> {
    ALL_QUEUES.iter().map(|queue| queue.as_str()).collect()
}

/// A JSON number as JavaScript writes one: a whole number without a fraction,
/// and `null` for what JSON cannot hold (`NaN`, infinities).
pub fn js_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// Node's `toNumberOrNull`: a number, or text holding one (PostgreSQL and
/// ClickHouse answer 64-bit integers as text), as a number; anything else `null`.
pub fn to_number_or_null(value: &Value) -> Value {
    match value {
        Value::Number(number) => number.as_f64().map_or(Value::Null, js_number),
        Value::String(text) => {
            let trimmed = text.trim();
            let parsed = if trimmed.is_empty() {
                Some(0.0)
            } else {
                trimmed.parse::<f64>().ok()
            };
            parsed.map_or(Value::Null, js_number)
        }
        Value::Bool(flag) => js_number(f64::from(u8::from(*flag))),
        _ => Value::Null,
    }
}

/// `value` as a number for arithmetic, `None` where [`to_number_or_null`] is `null`.
pub fn number_of(value: &Value) -> Option<f64> {
    to_number_or_null(value).as_f64()
}

/// A time as JavaScript's `toISOString` writes it (milliseconds, `Z`).
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Node's `toIsoOrNull`: a time as ISO text, `null` for no time, an unreadable
/// one, or ClickHouse's `1970-01-01` zero `DateTime`.
pub fn to_iso_or_null(value: &Value) -> Value {
    let Some(raw) = value.as_str().filter(|raw| !raw.is_empty()) else {
        return Value::Null;
    };
    if raw.starts_with("1970-01-01") {
        return Value::Null;
    }
    parse_time(raw).map_or(Value::Null, |at| Value::String(iso(at)))
}

/// Reads the times PostgreSQL and ClickHouse write: RFC 3339, or
/// `YYYY-MM-DD HH:MM:SS[.fff]` in UTC.
pub fn parse_time(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    DateTime::parse_from_rfc3339(trimmed)
        .map(|at| at.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .map(|naive| naive.and_utc())
        })
}

/// Node's `scrubSecretsFromMessage`: a message with the credentials it quotes
/// taken out.
pub fn scrub_secrets(message: &str) -> String {
    ou_log_redaction::redact_log_string(message)
}

/// The first `max` characters of `text`.
pub fn clip_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn pg_num(row: &PgRow, column: &str) -> Value {
    row.try_get::<Option<f64>, _>(column)
        .ok()
        .flatten()
        .map_or(Value::Null, js_number)
}

fn pg_text(row: &PgRow, column: &str) -> Value {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .filter(|text| !text.is_empty())
        .map_or(Value::Null, Value::String)
}

fn pg_bool(row: &PgRow, column: &str) -> bool {
    row.try_get::<Option<bool>, _>(column)
        .ok()
        .flatten()
        .unwrap_or(false)
}

fn pg_iso(row: &PgRow, column: &str) -> Value {
    row.try_get::<Option<DateTime<Utc>>, _>(column)
        .ok()
        .flatten()
        .map_or(Value::Null, |at| to_iso_or_null(&Value::String(iso(at))))
}

/// `result`'s value; `None`, logged as what `what` failed to read, when it failed.
pub fn logged<T, E: std::fmt::Display>(result: Result<T, E>, what: &str) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::debug!("AdminHealth: {what} unavailable: {err}");
            None
        }
    }
}

/// Puts `found` at `key` of `result`, keeping what is there (Node's `null`
/// or `[]`) when a probe found nothing.
pub fn put(result: &mut Value, key: &str, found: Option<Value>) {
    let kept = result[key].take();
    result[key] = found.unwrap_or(kept);
}

/// What a probe that answers one JSON value (`answer`) answered.
async fn pg_answer(pool: &PgPool, sql: &'static str, probe: &str) -> Option<Value> {
    let answer = sqlx::query_scalar::<_, Value>(sql).fetch_one(pool).await;
    logged(answer, probe)
}

async fn pg_rows(pool: &PgPool, sql: &'static str, probe: &str) -> Option<Vec<PgRow>> {
    logged(sqlx::query(sql).fetch_all(pool).await, probe)
}

async fn pg_first_row(pool: &PgPool, sql: &'static str, probe: &str) -> Option<PgRow> {
    pg_rows(pool, sql, probe)
        .await
        .and_then(|rows| rows.into_iter().next())
}

// ---------------------------------------------------------------------------
// PostgreSQL
// ---------------------------------------------------------------------------

/// Node's `getPostgresStats`: whether PostgreSQL answers, and its database's size.
pub async fn postgres_stats(pool: &PgPool) -> Value {
    match sqlx::query_scalar::<_, Option<f64>>(
        "SELECT pg_database_size(current_database())::float8 AS size",
    )
    .fetch_one(pool)
    .await
    {
        Ok(size) => json!({
            "connected": true,
            "databaseSizeInBytes": size.map_or(Value::Null, js_number),
        }),
        Err(err) => {
            tracing::error!("AdminHealth: failed to read Postgres stats: {err}");
            json!({ "connected": false, "databaseSizeInBytes": null })
        }
    }
}

const PG_IDENTITY_SQL: &str = r#"SELECT
       current_setting('cluster_name', true) AS cluster_name,
       current_setting('server_version') AS server_version,
       pg_is_in_recovery() AS in_recovery,
       ROUND(EXTRACT(EPOCH FROM (now() - pg_postmaster_start_time())))::float8 AS uptime_seconds"#;

const PG_REPLICATION_SQL: &str = r#"SELECT COALESCE(json_agg(json_build_object(
       'applicationName', NULLIF(application_name, ''),
       'clientAddr', host(client_addr),
       'state', NULLIF(state, ''),
       'syncState', NULLIF(sync_state, ''),
       'writeLagSeconds', COALESCE(EXTRACT(EPOCH FROM write_lag), 0)::float8,
       'flushLagSeconds', COALESCE(EXTRACT(EPOCH FROM flush_lag), 0)::float8,
       'replayLagSeconds', COALESCE(EXTRACT(EPOCH FROM replay_lag), 0)::float8,
       'bytesBehind', (CASE WHEN pg_is_in_recovery() THEN NULL
                            ELSE pg_wal_lsn_diff(pg_current_wal_lsn(), replay_lsn) END)::float8
     ) ORDER BY application_name ASC), '[]'::json) AS answer
     FROM pg_stat_replication"#;

const PG_SLOTS_SQL: &str = r#"SELECT COALESCE(json_agg(json_build_object(
       'slotName', NULLIF(slot_name::text, ''),
       'slotType', NULLIF(slot_type, ''),
       'active', COALESCE(active, false),
       'walStatus', COALESCE(wal_status, 'unknown'),
       'retainedBytes', (CASE WHEN pg_is_in_recovery() THEN NULL
                              ELSE pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) END)::float8,
       'safeWalSizeBytes', safe_wal_size::float8
     ) ORDER BY slot_name ASC), '[]'::json) AS answer
     FROM pg_replication_slots"#;

const PG_CONNECTIONS_SQL: &str = r#"SELECT
       (SELECT setting::int FROM pg_settings WHERE name = 'max_connections')::float8 AS max_connections,
       (count(*) FILTER (WHERE backend_type = 'client backend'))::float8 AS total,
       (count(*) FILTER (WHERE backend_type = 'client backend' AND state = 'active'))::float8 AS active,
       (count(*) FILTER (WHERE backend_type = 'client backend' AND state = 'idle'))::float8 AS idle,
       (count(*) FILTER (WHERE backend_type = 'client backend' AND state = 'idle in transaction'))::float8 AS idle_in_transaction,
       (count(*) FILTER (WHERE wait_event_type = 'Lock'))::float8 AS waiting_on_lock,
       (count(*) FILTER (WHERE cardinality(pg_blocking_pids(pid)) > 0))::float8 AS blocked,
       COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - xact_start))), 0)::float8 AS longest_transaction_seconds,
       COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - query_start) FILTER (WHERE state = 'active'))), 0)::float8 AS longest_active_query_seconds,
       COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - state_change) FILTER (WHERE state = 'idle in transaction'))), 0)::float8 AS longest_idle_in_transaction_seconds
     FROM pg_stat_activity"#;

const PG_DATABASE_SQL: &str = r#"SELECT
       numbackends::float8 AS numbackends,
       xact_commit::float8 AS xact_commit,
       xact_rollback::float8 AS xact_rollback,
       (CASE WHEN (blks_hit + blks_read) > 0
             THEN ROUND(blks_hit::numeric / (blks_hit + blks_read) * 100, 2)
             ELSE NULL END)::float8 AS cache_hit_ratio,
       deadlocks::float8 AS deadlocks,
       conflicts::float8 AS conflicts,
       temp_files::float8 AS temp_files,
       temp_bytes::float8 AS temp_bytes,
       stats_reset
     FROM pg_stat_database
     WHERE datname = current_database()"#;

const PG_WRAPAROUND_SQL: &str = r#"SELECT
       max(age(datfrozenxid))::float8 AS max_xid_age,
       (SELECT setting::bigint FROM pg_settings WHERE name = 'autovacuum_freeze_max_age')::float8 AS freeze_max_age
     FROM pg_database"#;

const PG_DEAD_TUPLES_SQL: &str = r#"SELECT
       schemaname::text AS schemaname,
       relname::text AS relname,
       n_dead_tup::float8 AS dead_tuples,
       n_live_tup::float8 AS live_tuples,
       last_autovacuum,
       last_autoanalyze,
       pg_total_relation_size(relid)::float8 AS total_bytes
     FROM pg_stat_user_tables
     ORDER BY n_dead_tup DESC
     LIMIT 8"#;

const PG_TABLE_SIZES_SQL: &str = r#"SELECT
       s.schemaname::text AS schemaname,
       s.relname::text AS relname,
       pg_total_relation_size(s.relid)::float8 AS total_bytes,
       (pg_table_size(s.relid)
         - COALESCE(pg_total_relation_size(c.reltoastrelid), 0))::float8 AS table_bytes,
       pg_indexes_size(s.relid)::float8 AS index_bytes,
       COALESCE(pg_total_relation_size(c.reltoastrelid), 0)::float8 AS toast_bytes,
       s.n_live_tup::float8 AS live_tuples,
       s.n_dead_tup::float8 AS dead_tuples
     FROM pg_stat_user_tables s
     JOIN pg_class c ON c.oid = s.relid
     ORDER BY pg_total_relation_size(s.relid) DESC
     LIMIT 10"#;

/// Node's `getPostgresClusterHealth`: streaming replication, slots, connection
/// saturation, lock pressure, cache-hit ratio, wraparound headroom and the
/// largest and most bloated tables. Each probe fails on its own and leaves
/// its part as Node left it (`null` or `[]`); `connected` is whether
/// PostgreSQL answered at all.
pub async fn postgres_cluster_health(pool: &PgPool) -> Value {
    let mut result = json!({
        "connected": false,
        "clusterName": null,
        "serverVersion": null,
        "isInRecovery": false,
        "role": null,
        "uptimeSeconds": null,
        "replication": [],
        "replicationSlots": [],
        "connections": null,
        "database": null,
        "wraparound": null,
        "topTablesByDeadTuples": [],
        "topTablesBySize": [],
        "databaseSizeInBytes": null,
    });
    if sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(pool)
        .await
        .is_err()
    {
        tracing::error!("AdminHealth: failed to read Postgres cluster health");
        return result;
    }
    result["connected"] = json!(true);

    let identity = pg_first_row(pool, PG_IDENTITY_SQL, "identity").await;
    let in_recovery = identity
        .as_ref()
        .is_some_and(|row| pg_bool(row, "in_recovery"));
    let role = if in_recovery { "standby" } else { "primary" };
    put(
        &mut result,
        "clusterName",
        identity.as_ref().map(|row| pg_text(row, "cluster_name")),
    );
    put(
        &mut result,
        "serverVersion",
        identity.as_ref().map(|row| pg_text(row, "server_version")),
    );
    result["isInRecovery"] = json!(in_recovery);
    put(&mut result, "role", identity.as_ref().map(|_| json!(role)));
    put(
        &mut result,
        "uptimeSeconds",
        identity.as_ref().map(|row| pg_num(row, "uptime_seconds")),
    );

    let replication = pg_answer(pool, PG_REPLICATION_SQL, "replication").await;
    put(&mut result, "replication", replication);
    let slots = pg_answer(pool, PG_SLOTS_SQL, "replication slot").await;
    put(&mut result, "replicationSlots", slots);

    let connections = pg_first_row(pool, PG_CONNECTIONS_SQL, "connection").await;
    put(
        &mut result,
        "connections",
        connections.map(|conn| {
            json!({
                "maxConnections": pg_num(&conn, "max_connections"),
                "total": pg_num(&conn, "total"),
                "active": pg_num(&conn, "active"),
                "idle": pg_num(&conn, "idle"),
                "idleInTransaction": pg_num(&conn, "idle_in_transaction"),
                "waitingOnLock": pg_num(&conn, "waiting_on_lock"),
                "blocked": pg_num(&conn, "blocked"),
                "longestTransactionSeconds": pg_num(&conn, "longest_transaction_seconds"),
                "longestActiveQuerySeconds": pg_num(&conn, "longest_active_query_seconds"),
                "longestIdleInTransactionSeconds": pg_num(&conn, "longest_idle_in_transaction_seconds"),
            })
        }),
    );

    let database = pg_first_row(pool, PG_DATABASE_SQL, "pg_stat_database").await;
    put(
        &mut result,
        "database",
        database.map(|db| {
            json!({
                "numBackends": pg_num(&db, "numbackends"),
                "xactCommit": pg_num(&db, "xact_commit"),
                "xactRollback": pg_num(&db, "xact_rollback"),
                "cacheHitRatio": pg_num(&db, "cache_hit_ratio"),
                "deadlocks": pg_num(&db, "deadlocks"),
                "conflicts": pg_num(&db, "conflicts"),
                "tempFiles": pg_num(&db, "temp_files"),
                "tempBytes": pg_num(&db, "temp_bytes"),
                "statsReset": pg_iso(&db, "stats_reset"),
            })
        }),
    );

    let wraparound = pg_first_row(pool, PG_WRAPAROUND_SQL, "wraparound").await;
    put(
        &mut result,
        "wraparound",
        wraparound.map(|wrap| {
            json!({
                "maxXidAge": pg_num(&wrap, "max_xid_age"),
                "autovacuumFreezeMaxAge": pg_num(&wrap, "freeze_max_age"),
            })
        }),
    );

    let dead_tuples = pg_rows(pool, PG_DEAD_TUPLES_SQL, "pg_stat_user_tables").await;
    put(
        &mut result,
        "topTablesByDeadTuples",
        dead_tuples.map(|rows| {
            rows.iter()
                .map(|row| {
                    json!({
                        "name": table_name(row),
                        "deadTuples": pg_num(row, "dead_tuples"),
                        "liveTuples": pg_num(row, "live_tuples"),
                        "lastAutovacuum": pg_iso(row, "last_autovacuum"),
                        "lastAutoanalyze": pg_iso(row, "last_autoanalyze"),
                        "totalSizeInBytes": pg_num(row, "total_bytes"),
                    })
                })
                .collect::<Value>()
        }),
    );

    let sizes = pg_rows(pool, PG_TABLE_SIZES_SQL, "table size").await;
    put(
        &mut result,
        "topTablesBySize",
        sizes.map(|rows| {
            rows.iter()
                .map(|row| {
                    json!({
                        "name": table_name(row),
                        "totalSizeInBytes": pg_num(row, "total_bytes"),
                        "tableSizeInBytes": pg_num(row, "table_bytes"),
                        "indexSizeInBytes": pg_num(row, "index_bytes"),
                        "toastSizeInBytes": pg_num(row, "toast_bytes"),
                        "liveTuples": pg_num(row, "live_tuples"),
                        "deadTuples": pg_num(row, "dead_tuples"),
                    })
                })
                .collect::<Value>()
        }),
    );

    result["databaseSizeInBytes"] = postgres_stats(pool).await["databaseSizeInBytes"].clone();
    result
}

fn table_name(row: &PgRow) -> String {
    let schema: String = row.try_get("schemaname").unwrap_or_default();
    let table: String = row.try_get("relname").unwrap_or_default();
    format!("{schema}.{table}")
}

// ---------------------------------------------------------------------------
// Valkey
// ---------------------------------------------------------------------------

/// What Valkey's `INFO` says of its memory, clients and persistence
/// (`RedisInfoSnapshot`), as the Valkey health page and its notifications read it.
#[derive(Debug, Clone, PartialEq)]
pub struct ValkeyInfoSnapshot {
    /// `used_memory`.
    pub used_memory_in_bytes: f64,
    /// `maxmemory` (`0`: no limit).
    pub max_memory_in_bytes: f64,
    /// `maxmemory_policy`, `unknown` when INFO leaves it out.
    pub max_memory_policy: String,
    /// `used_memory` as a share of `maxmemory`, `None` without a limit.
    pub memory_utilization_percent: Option<f64>,
    /// `connected_clients`.
    pub connected_clients: f64,
    /// `maxclients`, from INFO or `CONFIG GET maxclients`.
    pub max_clients: Option<f64>,
    /// `connected_clients` as a share of `maxclients`.
    pub client_utilization_percent: Option<f64>,
    /// `blocked_clients`.
    pub blocked_clients: f64,
    /// `evicted_keys` since Valkey started.
    pub evicted_keys: f64,
    /// `rejected_connections` since Valkey started.
    pub rejected_connections: f64,
    /// `rdb_last_bgsave_status`.
    pub rdb_last_bgsave_status: String,
    /// Whether `aof_enabled` is `1`.
    pub is_aof_enabled: bool,
    /// `aof_last_write_status`.
    pub aof_last_write_status: String,
    /// `aof_last_bgrewrite_status`.
    pub aof_last_bgrewrite_status: String,
    /// `uptime_in_seconds`.
    pub uptime_in_seconds: f64,
    /// `run_id`.
    pub run_id: String,
}

impl ValkeyInfoSnapshot {
    /// The snapshot as Node serialized it into a health log's metadata.
    pub fn to_json(&self) -> Value {
        json!({
            "usedMemoryInBytes": js_number(self.used_memory_in_bytes),
            "maxMemoryInBytes": js_number(self.max_memory_in_bytes),
            "maxMemoryPolicy": self.max_memory_policy,
            "memoryUtilizationPercent": self.memory_utilization_percent.map_or(Value::Null, js_number),
            "connectedClients": js_number(self.connected_clients),
            "maxClients": self.max_clients.map_or(Value::Null, js_number),
            "clientUtilizationPercent": self.client_utilization_percent.map_or(Value::Null, js_number),
            "blockedClients": js_number(self.blocked_clients),
            "evictedKeys": js_number(self.evicted_keys),
            "rejectedConnections": js_number(self.rejected_connections),
            "rdbLastBgsaveStatus": self.rdb_last_bgsave_status,
            "isAofEnabled": self.is_aof_enabled,
            "aofLastWriteStatus": self.aof_last_write_status,
            "aofLastBgrewriteStatus": self.aof_last_bgrewrite_status,
            "uptimeInSeconds": js_number(self.uptime_in_seconds),
            "runId": self.run_id,
        })
    }
}

/// Node's `parseRedisInfo`: INFO's `field:value` lines, sections and blank lines skipped.
pub fn parse_valkey_info(info: &str) -> BTreeMap<String, String> {
    info.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            line.find(':')
                .filter(|at| *at > 0)
                .map(|at| (line[..at].to_string(), line[at + 1..].to_string()))
        })
        .collect()
}

fn info_number(info: &BTreeMap<String, String>, field: &str) -> f64 {
    info.get(field)
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

fn info_text(info: &BTreeMap<String, String>, field: &str) -> String {
    info.get(field)
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| "unknown".to_string())
}

/// Node's `buildRedisInfoSnapshot`.
pub fn build_valkey_info_snapshot(
    info: &BTreeMap<String, String>,
    max_clients: Option<f64>,
) -> ValkeyInfoSnapshot {
    let max_memory = info_number(info, "maxmemory");
    let used_memory = info_number(info, "used_memory");
    let connected_clients = info_number(info, "connected_clients");
    ValkeyInfoSnapshot {
        used_memory_in_bytes: used_memory,
        max_memory_in_bytes: max_memory,
        max_memory_policy: info_text(info, "maxmemory_policy"),
        memory_utilization_percent: (max_memory > 0.0).then_some(used_memory / max_memory * 100.0),
        connected_clients,
        max_clients,
        client_utilization_percent: max_clients
            .filter(|max| *max > 0.0)
            .map(|max| connected_clients / max * 100.0),
        blocked_clients: info_number(info, "blocked_clients"),
        evicted_keys: info_number(info, "evicted_keys"),
        rejected_connections: info_number(info, "rejected_connections"),
        rdb_last_bgsave_status: info_text(info, "rdb_last_bgsave_status"),
        is_aof_enabled: info.get("aof_enabled").is_some_and(|value| value == "1"),
        aof_last_write_status: info_text(info, "aof_last_write_status"),
        aof_last_bgrewrite_status: info_text(info, "aof_last_bgrewrite_status"),
        uptime_in_seconds: info_number(info, "uptime_in_seconds"),
        run_id: info.get("run_id").cloned().unwrap_or_default(),
    }
}

/// A Valkey reply read as a number.
pub fn reply_number(reply: &fred::types::Value) -> Option<f64> {
    match reply {
        fred::types::Value::Integer(value) => Some(*value as f64),
        fred::types::Value::String(text) => text.trim().parse::<f64>().ok(),
        fred::types::Value::Bytes(bytes) => std::str::from_utf8(bytes).ok()?.trim().parse().ok(),
        _ => None,
    }
}

/// `maxclients` as `INFO` reports it.
pub fn info_max_clients(info: &BTreeMap<String, String>) -> Option<f64> {
    info.get("maxclients")
        .and_then(|raw| raw.trim().parse::<f64>().ok())
}

/// `maxclients` as `CONFIG GET maxclients` answers it (Node's `getMaxClients`
/// for a server whose `INFO` leaves it out): a `[name, value]` array, or a
/// map under RESP3.
pub async fn config_max_clients(valkey: &ValkeyCacheBackend) -> Option<f64> {
    let command = CustomCommand::new_static("CONFIG", ClusterHash::Random, false);
    let reply: Result<fred::types::Value, _> = valkey
        .client()
        .custom(command, vec!["GET", "maxclients"])
        .await;
    let values = reply.ok()?.into_array();
    values.get(1).and_then(reply_number)
}

/// `maxclients` from `info`, else from `CONFIG GET maxclients`.
pub async fn valkey_max_clients(
    valkey: &ValkeyCacheBackend,
    info: &BTreeMap<String, String>,
) -> Option<f64> {
    match info_max_clients(info) {
        Some(from_info) => Some(from_info),
        None => config_max_clients(valkey).await,
    }
}

/// Node's `readInfoSnapshot`: Valkey's `INFO`, read as one snapshot.
pub async fn read_valkey_info_snapshot(
    valkey: &ValkeyCacheBackend,
) -> Result<ValkeyInfoSnapshot, String> {
    let raw: Result<String, _> = valkey.client().info(None).await;
    let raw = raw.map_err(|err| err.to_string())?;
    let info = parse_valkey_info(&raw);
    let max_clients = valkey_max_clients(valkey, &info).await;
    Ok(build_valkey_info_snapshot(&info, max_clients))
}

/// Node's `buildRedisStatsPayload`: what `/redis` and the overview say of Valkey.
pub fn valkey_stats_payload(snapshot: Option<&ValkeyInfoSnapshot>) -> Value {
    let Some(snapshot) = snapshot else {
        return json!({
            "connected": false,
            "usedMemoryInBytes": null,
            "maxMemoryInBytes": null,
            "maxMemoryPolicy": null,
            "connectedClients": null,
            "maxClients": null,
            "blockedClients": null,
            "evictedKeys": null,
            "rejectedConnections": null,
            "rdbLastBgsaveStatus": null,
            "aofEnabled": null,
            "aofLastWriteStatus": null,
            "aofLastBgrewriteStatus": null,
        });
    };
    json!({
        "connected": true,
        "usedMemoryInBytes": js_number(snapshot.used_memory_in_bytes),
        "maxMemoryInBytes": js_number(snapshot.max_memory_in_bytes),
        "maxMemoryPolicy": snapshot.max_memory_policy,
        "connectedClients": js_number(snapshot.connected_clients),
        "maxClients": snapshot.max_clients.map_or(Value::Null, js_number),
        "blockedClients": js_number(snapshot.blocked_clients),
        "evictedKeys": js_number(snapshot.evicted_keys),
        "rejectedConnections": js_number(snapshot.rejected_connections),
        "rdbLastBgsaveStatus": snapshot.rdb_last_bgsave_status,
        "aofEnabled": snapshot.is_aof_enabled,
        "aofLastWriteStatus": snapshot.aof_last_write_status,
        "aofLastBgrewriteStatus": snapshot.aof_last_bgrewrite_status,
    })
}

/// Node's `getRedisStats`: Valkey's INFO stats, `connected: false` with every
/// field `null` when it does not answer, and `configured: false` with them on a
/// server that runs without one.
pub async fn valkey_stats(valkey: Option<&ValkeyCacheBackend>) -> Value {
    let Some(valkey) = valkey else {
        let mut stats = valkey_stats_payload(None);
        stats["configured"] = json!(false);
        return stats;
    };
    let snapshot = logged(read_valkey_info_snapshot(valkey).await, "Redis stats");
    valkey_stats_payload(snapshot.as_ref())
}

// ---------------------------------------------------------------------------
// Background queues
// ---------------------------------------------------------------------------

/// One queue's job counts (`QueueStats`), read from `ou_jobs` and
/// `ou_job_dead_letters`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueueCounts {
    /// Queued jobs that are due.
    pub waiting: u64,
    /// Running jobs.
    pub active: u64,
    /// Completed jobs still kept.
    pub completed: u64,
    /// Jobs that ran out of attempts (`ou_job_dead_letters`).
    pub failed: u64,
    /// Queued jobs not yet due, scheduled runs included.
    pub raw_delayed: u64,
    /// Scheduled runs not yet due.
    pub scheduled: u64,
}

impl QueueCounts {
    /// The counts as `Queue.getQueueStats` answered them.
    pub fn to_json(&self) -> Value {
        json!({
            "waiting": self.waiting,
            "active": self.active,
            "completed": self.completed,
            "failed": self.failed,
            "delayed": self.raw_delayed.saturating_sub(self.scheduled),
            "scheduled": self.scheduled,
            "repeatable": self.scheduled,
            "total": self.waiting + self.active + self.completed + self.failed + self.raw_delayed,
        })
    }
}

fn count_of(row: &PgRow, column: &str) -> u64 {
    u64::try_from(row.try_get::<i64, _>(column).unwrap_or(0)).unwrap_or(0)
}

/// Each of `queues`' counts, its parts' included; a queue with no jobs counts zero of each.
pub async fn read_queue_counts(
    pool: &PgPool,
    queues: &[&str],
) -> Result<HashMap<String, QueueCounts>, sqlx::Error> {
    let names: Vec<String> = queues.iter().map(|name| (*name).to_string()).collect();
    let job_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {QUEUE_OF_SQL} AS "of_queue",
                  COUNT(*) FILTER (WHERE "status" = 'queued' AND "available_at" <= NOW()) AS waiting,
                  COUNT(*) FILTER (WHERE "status" = 'running') AS active,
                  COUNT(*) FILTER (WHERE "status" = 'completed') AS completed,
                  COUNT(*) FILTER (WHERE "status" = 'queued' AND "available_at" > NOW()) AS raw_delayed,
                  COUNT(*) FILTER (
                      WHERE "status" = 'queued' AND "available_at" > NOW()
                        AND ("payload"->'isScheduledRun' = 'true'::jsonb
                             OR starts_with(COALESCE("idempotency_key", ''), 'repeat:'))
                  ) AS scheduled
           FROM "ou_jobs"
           WHERE {QUEUE_OF_SQL} = ANY($1::text[])
           GROUP BY 1"#
    )))
    .bind(&names)
    .fetch_all(pool)
    .await?;
    let failed_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {QUEUE_OF_SQL} AS "of_queue", COUNT(*) AS failed
           FROM "ou_job_dead_letters"
           WHERE {QUEUE_OF_SQL} = ANY($1::text[])
           GROUP BY 1"#
    )))
    .bind(&names)
    .fetch_all(pool)
    .await?;
    let mut counts: HashMap<String, QueueCounts> = names
        .iter()
        .map(|name| (name.clone(), QueueCounts::default()))
        .collect();
    for row in &job_rows {
        let entry = counts
            .entry(row.try_get::<String, _>("of_queue").unwrap_or_default())
            .or_default();
        entry.waiting = count_of(row, "waiting");
        entry.active = count_of(row, "active");
        entry.completed = count_of(row, "completed");
        entry.raw_delayed = count_of(row, "raw_delayed");
        entry.scheduled = count_of(row, "scheduled");
    }
    for row in &failed_rows {
        counts
            .entry(row.try_get::<String, _>("of_queue").unwrap_or_default())
            .or_default()
            .failed = count_of(row, "failed");
    }
    Ok(counts)
}

struct JobNamePatterns {
    uuid: Regex,
    long_id: Regex,
}

static JOB_NAME_PATTERNS: LazyLock<Option<JobNamePatterns>> = LazyLock::new(|| {
    Some(JobNamePatterns {
        uuid: Regex::new(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
            .ok()?,
        long_id: Regex::new(r"(?i)[0-9a-f]{16,}|\d{6,}").ok()?,
    })
});

fn replace_all(regex: &Regex, text: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for found in regex.find_iter(text) {
        out.push_str(&text[last..found.start()]);
        out.push_str(with);
        last = found.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Node's `getJobGroupName`: a job's name with its ids written `<id>`, so one
/// job is counted once; `unknown` for none, cut at 120 characters.
pub fn job_group_name(job_name: &str) -> String {
    let named = JOB_NAME_PATTERNS
        .as_ref()
        .map_or(job_name.to_string(), |patterns| {
            let without_uuids = replace_all(&patterns.uuid, job_name, QUEUE_JOB_NAME_ID_MARK);
            replace_all(&patterns.long_id, &without_uuids, QUEUE_JOB_NAME_ID_MARK)
        });
    let trimmed = named.trim();
    if trimmed.is_empty() {
        return "unknown".to_string();
    }
    clip_chars(trimmed, QUEUE_JOB_NAME_MAX_LENGTH)
}

/// The name of the job a dead letter's `payload` ran: its `jobName`, else the
/// queue's for a queue whose jobs carry none.
pub fn job_name_of(queue: &str, payload: &Value) -> String {
    payload
        .get("jobName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(queue)
        .to_string()
}

/// A queue's failures of the last hour when none failed in it.
fn no_recent_failures() -> Value {
    json!({"lastFifteenMinutes": 0, "lastHour": 0, "lastAt": null, "job": null, "reason": null})
}

/// Each queue's failed jobs of the last hour (Node's `QueueJobFailures`
/// summarized per queue, `InstallationHealthQueueFailures`): how many failed
/// in the hour and in its last 15 minutes, and the latest's job and reason.
pub async fn read_recent_queue_failures(
    pool: &PgPool,
    queues: &[&str],
    now: DateTime<Utc>,
) -> Result<HashMap<String, Value>, sqlx::Error> {
    let names: Vec<String> = queues.iter().map(|name| (*name).to_string()).collect();
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "queue", "payload", "last_error", "failed_at"
           FROM "ou_job_dead_letters"
           WHERE {QUEUE_OF_SQL} = ANY($1::text[]) AND "failed_at" >= $2
           ORDER BY "failed_at" DESC, "id" DESC"#
    )))
    .bind(&names)
    .bind(now - ChronoDuration::hours(1))
    .fetch_all(pool)
    .await?;
    let recent_from = now - ChronoDuration::minutes(15);
    let mut summaries: HashMap<String, Value> = names
        .iter()
        .map(|name| (name.clone(), no_recent_failures()))
        .collect();
    for row in &rows {
        let queue: String = row.try_get("queue").unwrap_or_default();
        let failed_at: DateTime<Utc> = row.try_get("failed_at").unwrap_or(now);
        let summary = summaries
            .entry(queue_of(&queue).to_string())
            .or_insert_with(no_recent_failures);
        let last_hour = summary["lastHour"].as_u64().unwrap_or(0) + 1;
        let last_fifteen = summary["lastFifteenMinutes"].as_u64().unwrap_or(0)
            + u64::from(failed_at >= recent_from);
        if summary["lastAt"].is_null() {
            let payload: Value = row.try_get("payload").unwrap_or(Value::Null);
            let error: Option<String> = row.try_get("last_error").unwrap_or(None);
            summary["lastAt"] = json!(iso(failed_at));
            summary["job"] = json!(job_group_name(&job_name_of(&queue, &payload)));
            summary["reason"] = json!(ou_log_redaction::describe_run_error(error.as_deref()));
        }
        summary["lastHour"] = json!(last_hour);
        summary["lastFifteenMinutes"] = json!(last_fifteen);
    }
    Ok(summaries)
}

/// Node's `QueueJobFailuresHealthUtil.isQueueFailing`: failing now by its
/// failures of the last 15 minutes, or - when those could not be read - by
/// any failed job it keeps.
pub fn is_queue_failing(recent_failures: &Value, failed_jobs_kept: u64) -> bool {
    if !recent_failures.is_object() {
        return failed_jobs_kept > 0;
    }
    recent_failures["lastFifteenMinutes"].as_u64().unwrap_or(0) >= QUEUE_JOB_FAILURES_FAILING_COUNT
}

fn liveness_fields(read: Option<&QueueLivenessSnapshot>) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert(
        "workers".to_string(),
        read.and_then(|r| r.workers)
            .map_or(Value::Null, Value::from),
    );
    fields.insert(
        "workerReleases".to_string(),
        Value::Array(
            read.map(|r| r.releases.as_slice())
                .unwrap_or_default()
                .iter()
                .map(|entry| json!({"release": entry.release, "workers": entry.workers}))
                .collect(),
        ),
    );
    fields.insert(
        "overdue".to_string(),
        read.and_then(|r| r.overdue)
            .map_or(Value::Null, Value::from),
    );
    fields
}

/// Node's `getQueueStats`: every queue's counts, the workers that take its
/// jobs and the release each runs, its scheduled runs overdue by more than
/// five minutes, and its failures of the last hour. A queue whose counts
/// could not be read answers `{ name, error: true, errorMessage }` with what
/// was read of its workers - never nothing.
pub async fn queue_stats(pool: &PgPool, now: DateTime<Utc>) -> Vec<Value> {
    let names = support_queue_names();
    let liveness: Vec<QueueLivenessSnapshot> = PgJobQueue::new(pool.clone())
        .queue_liveness(&names, now, OVERDUE_SCHEDULED_JOB_AFTER)
        .await
        .inspect_err(|err| tracing::debug!("AdminHealth: queue liveness unreadable: {err}"))
        .unwrap_or_default();
    let recent = read_recent_queue_failures(pool, &names, now)
        .await
        .inspect_err(|err| tracing::debug!("AdminHealth: queue failures unreadable: {err}"))
        .ok();
    let counts = read_queue_counts(pool, &names).await;
    names
        .iter()
        .map(|name| {
            let mut entry = Map::new();
            entry.insert("name".to_string(), json!(name));
            let mut fields = liveness_fields(liveness.iter().find(|read| read.queue == *name));
            fields.insert(
                "recentFailures".to_string(),
                recent
                    .as_ref()
                    .and_then(|by_queue| by_queue.get(*name).cloned())
                    .unwrap_or(Value::Null),
            );
            match &counts {
                Ok(by_queue) => {
                    let queue_counts = by_queue.get(*name).copied().unwrap_or_default();
                    let numbers = queue_counts.to_json().as_object().cloned();
                    entry.extend(numbers.unwrap_or_default());
                    entry.extend(fields);
                    entry.insert("error".to_string(), json!(false));
                }
                Err(err) => {
                    entry.extend(fields);
                    entry.insert("error".to_string(), json!(true));
                    entry.insert(
                        "errorMessage".to_string(),
                        json!(scrub_secrets(&err.to_string())),
                    );
                }
            }
            Value::Object(entry)
        })
        .collect()
}

/// Node's `getHealthSummary`'s roll-up of the queues for the overview.
pub fn summarize_queues(queues: &[Value]) -> Value {
    let mut total = 0u64;
    let mut healthy = 0u64;
    let mut failing = 0u64;
    let mut unavailable = 0u64;
    let mut without_workers = 0u64;
    let mut overdue_queues = 0u64;
    let mut workers_unknown = 0u64;
    let mut failed_jobs = 0f64;
    let mut waiting_jobs = 0f64;
    let mut delayed_jobs = 0f64;
    let mut scheduled_jobs = 0f64;
    for queue in queues {
        total += 1;
        let workers = number_of(&queue["workers"]);
        if workers.is_none() {
            workers_unknown += 1;
        }
        if queue["error"].as_bool().unwrap_or(false) {
            unavailable += 1;
            continue;
        }
        let failed = number_of(&queue["failed"]).unwrap_or(0.0);
        failed_jobs += failed;
        waiting_jobs += number_of(&queue["waiting"]).unwrap_or(0.0);
        delayed_jobs += number_of(&queue["delayed"]).unwrap_or(0.0);
        scheduled_jobs += number_of(&queue["scheduled"])
            .or_else(|| number_of(&queue["repeatable"]))
            .unwrap_or(0.0);
        if workers == Some(0.0) {
            without_workers += 1;
        } else if number_of(&queue["overdue"]).unwrap_or(0.0) > 0.0 {
            overdue_queues += 1;
        } else if is_queue_failing(&queue["recentFailures"], failed as u64) {
            failing += 1;
        } else {
            healthy += 1;
        }
    }
    json!({
        "totalQueues": total,
        "healthyQueues": healthy,
        "failingQueues": failing,
        "unavailableQueues": unavailable,
        "withoutWorkersQueues": without_workers,
        "overdueQueues": overdue_queues,
        "workersUnknownQueues": workers_unknown,
        "failedJobs": js_number(failed_jobs),
        "waitingJobs": js_number(waiting_jobs),
        "delayedJobs": js_number(delayed_jobs),
        "scheduledJobs": js_number(scheduled_jobs),
    })
}

/// Node's `getHealthSummary`: the overview's roll-up of PostgreSQL,
/// ClickHouse (`clickhouse_connected`), Valkey and the queues.
pub fn health_summary(
    postgres: &Value,
    clickhouse_connected: bool,
    valkey: &Value,
    queues: &[Value],
) -> Value {
    let mut redis = json!({
        "connected": valkey["connected"].as_bool().unwrap_or(false),
        "usedMemoryInBytes": valkey["usedMemoryInBytes"],
        "maxMemoryInBytes": valkey["maxMemoryInBytes"],
    });
    // On a server that runs without Valkey.
    if let Some(configured) = valkey.get("configured") {
        redis["configured"] = configured.clone();
    }
    json!({
        "postgres": {
            "connected": postgres["connected"].as_bool().unwrap_or(false),
            "databaseSizeInBytes": postgres["databaseSizeInBytes"],
        },
        "clickhouse": { "connected": clickhouse_connected },
        "redis": redis,
        "queues": summarize_queues(queues),
    })
}

// ---------------------------------------------------------------------------
// One queue's failed jobs
// ---------------------------------------------------------------------------

struct FailurePatterns {
    timeout_reason: Regex,
    timeout_stack: Regex,
    stalled_reason: Regex,
    stalled_hint: Regex,
    log_prefix: Regex,
    synthetic_log: Regex,
    last_step_in_reason: Regex,
}

static FAILURE_PATTERNS: LazyLock<Option<FailurePatterns>> = LazyLock::new(|| {
    Some(FailurePatterns {
        timeout_reason: Regex::new(
            r"(?i)\bjob timeout\b|\btimed out\b|\btimeoutexception\b|\bexceeded its\b.+\blimit\b",
        )
        .ok()?,
        timeout_stack: Regex::new(r"(?i)TimeoutException|runJobWithTimeout").ok()?,
        stalled_reason: Regex::new(
            r"(?i)stalled more than allowable limit|\bjob stalled\b|\bmissing lock\b",
        )
        .ok()?,
        stalled_hint: Regex::new(r"(?i)stalled|lock").ok()?,
        log_prefix: Regex::new(r"^\[[^\]]+\]\s*").ok()?,
        synthetic_log: Regex::new(
            r#"(?i)^(?:Job Timeout:|Time limit of .+ reached|Failed with error:|Started "|Additional log lines omitted)"#,
        )
        .ok()?,
        last_step_in_reason: Regex::new(r"(?i)Last step:\s*(.+?)\.?\s*$").ok()?,
    })
});

/// Node's `classifyQueueJobFailure`: `timeout` for a time limit in the
/// reason or the stack trace, `stalled` for a stall in the reason (or a
/// stalled job that lost its lock), `error` else.
pub fn classify_job_failure(
    failed_reason: &str,
    stack_trace: &str,
    stalled_counter: Option<i64>,
) -> &'static str {
    FAILURE_PATTERNS.as_ref().map_or("error", |patterns| {
        if patterns.timeout_reason.is_match(failed_reason)
            || patterns.timeout_stack.is_match(stack_trace)
        {
            "timeout"
        } else if patterns.stalled_reason.is_match(failed_reason)
            || (stalled_counter.unwrap_or(0) > 0 && patterns.stalled_hint.is_match(failed_reason))
        {
            "stalled"
        } else {
            "error"
        }
    })
}

/// Node's `extractLastExecutionStep`: the last line of the job's log that is
/// not one the queue worker wrote itself, or the `Last step:` its reason
/// names; `null` for neither.
pub fn last_execution_step(logs: &[String], failed_reason: &str) -> Value {
    FAILURE_PATTERNS.as_ref().map_or(Value::Null, |patterns| {
        let step = logs.iter().rev().find_map(|line| {
            let line = line.trim();
            let start = patterns
                .log_prefix
                .find(line)
                .map_or(0, |prefix| prefix.end());
            let body = line[start..].trim();
            (!body.is_empty() && !patterns.synthetic_log.is_match(body)).then(|| body.to_string())
        });
        let named = || {
            let mut groups = patterns.last_step_in_reason.create_captures();
            patterns
                .last_step_in_reason
                .captures(failed_reason, &mut groups);
            groups
                .get_group(1)
                .map(|span| failed_reason[span.range()].trim().to_string())
                .filter(|named| !named.is_empty())
        };
        step.or_else(named).map_or(Value::Null, Value::String)
    })
}

/// Node's `extractQueueJobRepeatInfo` of a job's options: its schedule
/// (`repeat.pattern`, or `repeat.cron`), every how many milliseconds it
/// repeats and how many times it ran, each `null` where it is not said.
pub fn repeat_info(options: &Value) -> (Value, Value, Value) {
    let repeat = &options["repeat"];
    let pattern = ["pattern", "cron"]
        .iter()
        .find_map(|key| {
            repeat[*key]
                .as_str()
                .map(str::trim)
                .filter(|p| !p.is_empty())
        })
        .map_or(Value::Null, |pattern| Value::String(pattern.to_string()));
    let every = number_of(&repeat["every"])
        .filter(|every| *every > 0.0)
        .map_or(Value::Null, js_number);
    let count = number_of(&repeat["count"])
        .filter(|count| *count >= 0.0)
        .map_or(Value::Null, |count| js_number(count.floor()));
    (pattern, every, count)
}

/// Milliseconds from `from` to `to`, never less than nothing; `null` where
/// either is not known.
fn millis_between(from: Option<DateTime<Utc>>, to: Option<DateTime<Utc>>) -> Value {
    from.zip(to).map_or(Value::Null, |(from, to)| {
        json!((to - from).num_milliseconds().max(0))
    })
}

/// A line of a job's log as Node answered it: without secrets, cut at
/// [`MAX_JOB_LOG_LINE_LENGTH`] characters.
fn log_line(line: &str) -> String {
    let scrubbed = scrub_secrets(line);
    if scrubbed.chars().count() > MAX_JOB_LOG_LINE_LENGTH {
        format!(
            "{}… (truncated)",
            clip_chars(&scrubbed, MAX_JOB_LOG_LINE_LENGTH)
        )
    } else {
        scrubbed
    }
}

/// Node's `capSerializedSize`: `value`, or a note of its size where it would
/// write more than `max_bytes`.
pub fn cap_serialized_size(value: Value, max_bytes: usize, label: &str) -> Value {
    let size = serde_json::to_string(&value)
        .map(|text| text.len())
        .unwrap_or(0);
    if size > max_bytes {
        return json!({
            "_truncated": true,
            "_note": format!("{label} omitted — exceeds {} KB after redaction", max_bytes / 1024),
            "_approxSizeBytes": size,
        });
    }
    value
}

/// Node's `redactFullFailedJob` of a job that ran out of attempts, as the
/// queue kept it ([`DeadLetter`]): its reason, its stack trace - each
/// attempt's error with the errors that caused it -, the last 200 lines of
/// its log, and its body and options, without secrets and capped; when it
/// was queued, started and failed, how long it waited and ran, its time
/// limit and schedule from its options, and the worker that ran it. What
/// this server keeps nothing of - a job's progress, return value, parent,
/// BullMQ's qualified queue name and repeat key - is `null`, and a stack
/// trace of a Rust error has no JavaScript timer frames.
pub fn failed_job(letter: &DeadLetter) -> Value {
    let failed_reason = clip_chars(
        &scrub_secrets(letter.last_error.as_deref().unwrap_or_default()),
        MAX_FAILED_REASON_LENGTH,
    );
    let stack_trace = clip_chars(
        &scrub_secrets(&letter.stack_trace.join("\n")),
        MAX_STACK_TRACE_LENGTH,
    );
    let skipped = letter.logs.len().saturating_sub(MAX_JOB_LOG_LINES);
    let logs: Vec<String> = letter.logs[skipped..]
        .iter()
        .map(|line| log_line(line))
        .collect();
    let options = letter.options.as_ref().map_or(Value::Null, |options| {
        cap_serialized_size(
            ou_log_redaction::redact_log_value(options),
            MAX_JOB_VALUE_BYTES,
            "Job options",
        )
    });
    let stalled_counter = letter.payload.get("stalledCounter").and_then(Value::as_i64);
    let delay = number_of(&options["delay"]);
    let due_at = letter
        .created_at
        .map(|at| at + ChronoDuration::milliseconds(delay.unwrap_or(0.0) as i64));
    let (repeat_pattern, repeat_every, repeat_count) = repeat_info(&options);
    let body = if letter.payload.get("jobName").is_some() {
        letter.payload.get("data").cloned().unwrap_or(Value::Null)
    } else {
        letter.payload.clone()
    };
    let data_keys: Vec<String> = body
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    let at = |time: Option<DateTime<Utc>>| time.map_or(Value::Null, |at| Value::String(iso(at)));
    json!({
        "id": letter.original_job_id.to_string(),
        "name": job_name_of(&letter.queue, &letter.payload),
        "attemptsMade": letter.attempts,
        "attemptsStarted": letter.attempts,
        "stalledCounter": stalled_counter,
        "priority": to_number_or_null(&options["priority"]),
        "delayMs": delay.map_or(Value::Null, js_number),
        "failedReason": failed_reason,
        "failureCategory": classify_job_failure(&failed_reason, &stack_trace, stalled_counter),
        "isSyntheticTimerStackTrace": false,
        "lastStep": last_execution_step(&logs, &failed_reason),
        "waitDurationMs": millis_between(due_at, letter.processed_at),
        "runDurationMs": millis_between(letter.processed_at, Some(letter.failed_at)),
        "totalDurationMs": millis_between(letter.created_at, Some(letter.failed_at)),
        "configuredTimeoutMs": to_number_or_null(&options["timeout"]),
        "repeatPattern": repeat_pattern,
        "repeatEveryMs": repeat_every,
        "repeatCount": repeat_count,
        "stackTrace": (!stack_trace.is_empty()).then_some(stack_trace),
        "logs": logs,
        "progress": null,
        "createdAt": at(letter.created_at),
        "processedAt": at(letter.processed_at),
        "finishedAt": at(Some(letter.failed_at)),
        "queueQualifiedName": null,
        "repeatJobKey": null,
        "deduplicationId": options["deduplication"]["id"].as_str(),
        "processedBy": letter.processed_by,
        "parentKey": null,
        "dataKeys": data_keys,
        "data": cap_serialized_size(
            ou_log_redaction::redact_log_value(&body),
            MAX_JOB_VALUE_BYTES,
            "Job body",
        ),
        "options": options,
        "returnValue": null,
    })
}

/// Node's `getFailedJobsForQueue` over `ou_job_dead_letters`: the 25 latest
/// jobs of `queue` that ran out of attempts, each as [`failed_job`] answers it.
pub async fn failed_jobs_for_queue(pool: &PgPool, queue: &str) -> Result<Vec<Value>, JobError> {
    let letters = PgJobQueue::new(pool.clone())
        .latest_dead_letters(queue, MAX_FAILED_JOBS_PER_QUEUE)
        .await?;
    Ok(letters.iter().map(failed_job).collect())
}

/// Whether `requested` names one of the queues the dashboards report on,
/// exactly as Node's `SUPPORT_QUEUE_NAMES` spells it.
pub fn known_queue(requested: &str) -> Option<&'static str> {
    support_queue_names()
        .into_iter()
        .find(|name| *name == requested)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fred::types::Value as Reply;

    #[test]
    fn a_probe_that_fails_keeps_what_was_there() {
        assert_eq!(logged(Ok::<_, String>(1), "a probe"), Some(1));
        assert_eq!(logged(Err::<i32, _>("refused"), "a probe"), None);
        let mut result = json!({ "replication": [], "role": null });
        put(&mut result, "replication", None);
        put(&mut result, "role", Some(json!("primary")));
        assert_eq!(result, json!({ "replication": [], "role": "primary" }));
    }

    #[test]
    fn numbers_and_times_are_answered_as_javascript_writes_them() {
        assert_eq!(js_number(3.0), json!(3));
        assert_eq!(js_number(2.5), json!(2.5));
        assert_eq!(js_number(f64::NAN), Value::Null);
        assert_eq!(js_number(1e300), json!(1e300));
        assert_eq!(to_number_or_null(&json!(7)), json!(7));
        assert_eq!(to_number_or_null(&json!("12")), json!(12));
        assert_eq!(to_number_or_null(&json!("  ")), json!(0));
        assert_eq!(to_number_or_null(&json!("abc")), Value::Null);
        assert_eq!(to_number_or_null(&json!(true)), json!(1));
        assert_eq!(to_number_or_null(&json!([1])), Value::Null);
        assert_eq!(number_of(&json!("4.5")), Some(4.5));
        assert_eq!(to_iso_or_null(&json!(5)), Value::Null);
        assert_eq!(to_iso_or_null(&json!("")), Value::Null);
        assert_eq!(to_iso_or_null(&json!("1970-01-01 00:00:00")), Value::Null);
        assert_eq!(to_iso_or_null(&json!("garbage")), Value::Null);
        assert_eq!(
            to_iso_or_null(&json!("2024-01-02 03:04:05")),
            json!("2024-01-02T03:04:05.000Z")
        );
        assert_eq!(
            to_iso_or_null(&json!("2024-01-02T03:04:05.5+01:00")),
            json!("2024-01-02T02:04:05.500Z")
        );
        assert_eq!(scrub_secrets("plain words"), "plain words");
        assert_eq!(clip_chars("héllo", 2), "hé");
        assert_eq!(support_queue_names().len(), 13);
        assert_eq!(known_queue("Worker"), Some("Worker"));
        assert_eq!(known_queue("worker"), None);
    }

    #[test]
    fn valkey_info_is_read_as_node_reads_it() {
        let info = parse_valkey_info(
            "# Memory\r\nused_memory:900\r\nmaxmemory:1000\r\n\r\n:orphan\r\nnocolon\r\naof_enabled:1\r\nmaxmemory_policy:\r\nmaxclients:50\r\nrun_id:abc\r\n",
        );
        assert_eq!(info.get("used_memory").map(String::as_str), Some("900"));
        assert!(!info.contains_key("nocolon") && !info.contains_key(""));
        assert_eq!(info_max_clients(&info), Some(50.0));
        assert_eq!(info_max_clients(&BTreeMap::new()), None);
        let snapshot = build_valkey_info_snapshot(&info, Some(50.0));
        assert_eq!(snapshot.memory_utilization_percent, Some(90.0));
        assert_eq!(snapshot.max_memory_policy, "unknown");
        assert!(snapshot.is_aof_enabled);
        assert_eq!(snapshot.client_utilization_percent, Some(0.0));
        assert_eq!(snapshot.run_id, "abc");
        assert_eq!(snapshot.to_json()["memoryUtilizationPercent"], json!(90));
        let mut bare = BTreeMap::new();
        bare.insert("used_memory".to_string(), "lots".to_string());
        let unlimited = build_valkey_info_snapshot(&bare, Some(0.0));
        assert_eq!(unlimited.used_memory_in_bytes, 0.0);
        assert_eq!(unlimited.memory_utilization_percent, None);
        assert_eq!(unlimited.client_utilization_percent, None);
        assert_eq!(unlimited.to_json()["maxClients"], json!(0));
        let payload = valkey_stats_payload(Some(&snapshot));
        assert_eq!(payload["connected"], true);
        assert_eq!(payload["maxClients"], json!(50));
        assert_eq!(payload["aofEnabled"], true);
        let none = valkey_stats_payload(None);
        assert_eq!(none["connected"], false);
        assert_eq!(none["usedMemoryInBytes"], Value::Null);
        assert_eq!(
            valkey_stats_payload(Some(&build_valkey_info_snapshot(&bare, None)))["maxClients"],
            Value::Null
        );
    }

    #[test]
    fn valkey_replies_are_read_as_numbers() {
        assert_eq!(reply_number(&Reply::Integer(5)), Some(5.0));
        assert_eq!(reply_number(&Reply::String(" 7 ".into())), Some(7.0));
        assert_eq!(
            reply_number(&Reply::Bytes(bytes::Bytes::from_static(b"9"))),
            Some(9.0)
        );
        assert_eq!(
            reply_number(&Reply::Bytes(bytes::Bytes::from_static(&[0xff]))),
            None
        );
        assert_eq!(reply_number(&Reply::Null), None);
    }

    #[test]
    fn queues_are_counted_named_and_rolled_up() {
        let counts = QueueCounts {
            waiting: 1,
            active: 2,
            completed: 3,
            failed: 4,
            raw_delayed: 7,
            scheduled: 5,
        };
        let stats = counts.to_json();
        assert_eq!(stats["delayed"], 2);
        assert_eq!(stats["repeatable"], 5);
        assert_eq!(stats["total"], 17);
        assert_eq!(
            job_group_name(
                "Sync 123e4567-e89b-12d3-a456-426614174000 for deadbeefdeadbeef0 #1234567"
            ),
            "Sync <id> for <id> #<id>"
        );
        assert_eq!(job_group_name("   "), "unknown");
        assert_eq!(job_group_name(&"x".repeat(200)).len(), 120);
        assert_eq!(
            job_name_of("Worker", &json!({ "jobName": "Job:Run" })),
            "Job:Run"
        );
        assert_eq!(job_name_of("Worker", &json!({ "jobName": "" })), "Worker");
        assert_eq!(job_name_of("Worker", &json!(null)), "Worker");
        assert!(is_queue_failing(&Value::Null, 1));
        assert!(!is_queue_failing(&Value::Null, 0));
        assert!(is_queue_failing(&json!({ "lastFifteenMinutes": 10 }), 0));
        assert!(!is_queue_failing(&json!({ "lastFifteenMinutes": 9 }), 50));
        let queues = vec![
            json!({ "name": "A", "error": true, "workers": null }),
            json!({ "name": "B", "error": false, "workers": 0, "failed": 1, "waiting": 2, "delayed": 3, "scheduled": 4 }),
            json!({ "name": "C", "error": false, "workers": 2, "overdue": 1, "repeatable": 6 }),
            json!({ "name": "D", "error": false, "workers": 2, "overdue": 0, "recentFailures": { "lastFifteenMinutes": 12 } }),
            json!({ "name": "E", "error": false, "workers": "3", "recentFailures": { "lastFifteenMinutes": 0 } }),
        ];
        let summary = summarize_queues(&queues);
        assert_eq!(
            summary,
            json!({
                "totalQueues": 5, "healthyQueues": 1, "failingQueues": 1, "unavailableQueues": 1,
                "withoutWorkersQueues": 1, "overdueQueues": 1, "workersUnknownQueues": 1,
                "failedJobs": 1, "waitingJobs": 2, "delayedJobs": 3, "scheduledJobs": 10,
            })
        );
        let overview = health_summary(
            &json!({ "connected": true, "databaseSizeInBytes": 10 }),
            false,
            &json!({ "connected": true, "usedMemoryInBytes": 1, "maxMemoryInBytes": 2 }),
            &queues,
        );
        assert_eq!(
            overview["postgres"],
            json!({ "connected": true, "databaseSizeInBytes": 10 })
        );
        assert_eq!(overview["clickhouse"], json!({ "connected": false }));
        assert_eq!(overview["redis"]["maxMemoryInBytes"], 2);
        assert_eq!(overview["queues"]["totalQueues"], 5);
    }

    #[test]
    fn failed_jobs_are_classified_and_capped() {
        assert_eq!(
            classify_job_failure("Job timeout of 300000ms exceeded", "", None),
            "timeout"
        );
        assert_eq!(
            classify_job_failure(
                "boom",
                "TimeoutException: x\n    at runJobWithTimeout",
                None
            ),
            "timeout"
        );
        assert_eq!(
            classify_job_failure("job stalled more than allowable limit", "", None),
            "stalled"
        );
        assert_eq!(
            classify_job_failure("it lost its lock", "", Some(1)),
            "stalled"
        );
        assert_eq!(
            classify_job_failure("it lost its lock", "", Some(0)),
            "error"
        );
        assert_eq!(classify_job_failure("boom", "", None), "error");
        assert_eq!(
            cap_serialized_size(json!({ "a": 1 }), 100, "Job body"),
            json!({ "a": 1 })
        );
        let capped = cap_serialized_size(json!({ "a": "x".repeat(4000) }), 2048, "Job body");
        assert_eq!(capped["_truncated"], true);
        assert_eq!(
            capped["_note"],
            "Job body omitted — exceeds 2 KB after redaction"
        );
    }

    fn lines(all: &[&str]) -> Vec<String> {
        all.iter().map(|line| (*line).to_string()).collect()
    }

    #[test]
    fn a_failed_job_says_its_last_step_and_schedule_as_node_read_them() {
        assert_eq!(
            last_execution_step(
                &lines(&[
                    "[+0ms] Started \"Job\" (timeout: 5m).",
                    "[+1s] Reading monitors",
                    "[+2s] Failed with error: boom",
                    "   ",
                ]),
                "boom",
            ),
            json!("Reading monitors")
        );
        assert_eq!(
            last_execution_step(&lines(&["a step with no time"]), ""),
            json!("a step with no time")
        );
        assert_eq!(
            last_execution_step(
                &lines(&["[+0ms] Started \"Job\" (timeout: 5m).", "[+1s]"]),
                "Job Timeout: ran out. Last step: Sending mail.",
            ),
            json!("Sending mail")
        );
        assert_eq!(last_execution_step(&[], "Last step: "), Value::Null);
        assert_eq!(last_execution_step(&[], "boom"), Value::Null);

        assert_eq!(
            repeat_info(&json!({
                "repeat": { "pattern": " */5 * * * * ", "every": 60000, "count": 3.7 }
            })),
            (json!("*/5 * * * *"), json!(60000), json!(3))
        );
        assert_eq!(
            repeat_info(
                &json!({ "repeat": { "pattern": " ", "cron": "0 * * * *", "every": 0, "count": -1 } })
            ),
            (json!("0 * * * *"), Value::Null, Value::Null)
        );
        assert_eq!(
            repeat_info(&Value::Null),
            (Value::Null, Value::Null, Value::Null)
        );
    }

    #[test]
    fn a_failed_job_answers_what_its_dead_letter_kept() {
        let failed_at = Utc::now();
        let mut logs: Vec<String> = (0..205).map(|n| format!("[+{n}ms] step {n}")).collect();
        logs.push("x".repeat(MAX_JOB_LOG_LINE_LENGTH + 5));
        let letter = DeadLetter {
            id: 9,
            original_job_id: 41,
            queue: "Worker".to_string(),
            payload: json!({
                "jobName": "Webhook:Send",
                "stalledCounter": 1,
                "data": { "url": "https://hooks.example.com", "apiKey": "sk-secret-value" },
            }),
            attempts: 2,
            last_error: Some("job failed: error sending request (password=hunter2)".to_string()),
            failed_at,
            created_at: Some(failed_at - ChronoDuration::seconds(70)),
            processed_at: Some(failed_at - ChronoDuration::seconds(2)),
            processed_by: Some("worker-a".to_string()),
            stack_trace: lines(&[
                "Attempt 1: job failed: refused\nCaused by: token=abcdef0123456789",
                "Attempt 2: job failed: error sending request",
            ]),
            logs,
            options: Some(json!({
                "attempts": 2, "delay": 60000, "priority": 1, "timeout": 30000,
                "repeat": { "pattern": "* * * * *" },
                "deduplication": { "id": "webhook-7" },
                "token": "abc",
            })),
        };
        let job = failed_job(&letter);
        assert_eq!(job["id"], "41");
        assert_eq!(job["name"], "Webhook:Send");
        assert_eq!(job["attemptsMade"], 2);
        assert_eq!(job["attemptsStarted"], 2);
        assert_eq!(job["stalledCounter"], 1);
        assert_eq!(job["priority"], 1);
        assert_eq!(job["delayMs"], 60000);
        let reason = job["failedReason"].as_str().unwrap_or_default();
        assert!(reason.starts_with("job failed: error sending request (password="));
        assert!(!reason.contains("hunter2"));
        assert_eq!(job["failureCategory"], "error");
        assert_eq!(job["isSyntheticTimerStackTrace"], false);
        let stack = job["stackTrace"].as_str().unwrap_or_default();
        assert!(stack.starts_with("Attempt 1: job failed: refused\nCaused by: token="));
        assert!(stack.ends_with("\nAttempt 2: job failed: error sending request"));
        assert!(!stack.contains("abcdef0123456789"), "{stack}");
        let answered = job["logs"].as_array().cloned().unwrap_or_default();
        assert_eq!(answered.len(), MAX_JOB_LOG_LINES);
        assert_eq!(answered[0], "[+6ms] step 6");
        let last = answered[MAX_JOB_LOG_LINES - 1].as_str().unwrap_or_default();
        assert!(last.ends_with("x… (truncated)"));
        assert_eq!(
            last.chars().count(),
            MAX_JOB_LOG_LINE_LENGTH + "… (truncated)".chars().count()
        );
        assert!(job["lastStep"]
            .as_str()
            .is_some_and(|step| step.starts_with("xxx")));
        // Due a minute after it was queued, started 8 seconds after that.
        assert_eq!(job["waitDurationMs"], 8000);
        assert_eq!(job["runDurationMs"], 2000);
        assert_eq!(job["totalDurationMs"], 70000);
        assert_eq!(job["configuredTimeoutMs"], 30000);
        assert_eq!(job["repeatPattern"], "* * * * *");
        assert_eq!(job["repeatEveryMs"], Value::Null);
        assert_eq!(job["repeatCount"], Value::Null);
        assert_eq!(
            job["createdAt"],
            json!(iso(failed_at - ChronoDuration::seconds(70)))
        );
        assert_eq!(
            job["processedAt"],
            json!(iso(failed_at - ChronoDuration::seconds(2)))
        );
        assert_eq!(job["finishedAt"], json!(iso(failed_at)));
        assert_eq!(job["deduplicationId"], "webhook-7");
        assert_eq!(job["processedBy"], "worker-a");
        assert_eq!(job["dataKeys"], json!(["apiKey", "url"]));
        assert_eq!(job["data"]["url"], "https://hooks.example.com");
        assert_ne!(job["data"]["apiKey"], "sk-secret-value");
        assert_eq!(job["options"]["attempts"], 2);
        assert_ne!(job["options"]["token"], "abc");
        for nothing in [
            "progress",
            "queueQualifiedName",
            "repeatJobKey",
            "parentKey",
            "returnValue",
        ] {
            assert_eq!(job[nothing], Value::Null, "{nothing}");
        }

        // A dead letter that kept nothing more: one an earlier release
        // wrote, or a queue whose jobs carry no name.
        let bare = DeadLetter {
            id: 10,
            original_job_id: 43,
            queue: "Telemetry".to_string(),
            payload: json!({ "logs": [1] }),
            attempts: 1,
            last_error: None,
            failed_at,
            created_at: None,
            processed_at: None,
            processed_by: None,
            stack_trace: Vec::new(),
            logs: Vec::new(),
            options: None,
        };
        let job = failed_job(&bare);
        assert_eq!(job["name"], "Telemetry");
        assert_eq!(job["failedReason"], "");
        assert_eq!(job["failureCategory"], "error");
        assert_eq!(job["dataKeys"], json!(["logs"]));
        for nothing in [
            "stackTrace",
            "options",
            "delayMs",
            "priority",
            "stalledCounter",
            "lastStep",
            "waitDurationMs",
            "runDurationMs",
            "totalDurationMs",
            "configuredTimeoutMs",
            "repeatPattern",
            "createdAt",
            "processedAt",
            "deduplicationId",
            "processedBy",
        ] {
            assert_eq!(job[nothing], Value::Null, "{nothing}");
        }
        assert_eq!(job["logs"], json!([]));
        assert!(job["finishedAt"].is_string());
    }
}
