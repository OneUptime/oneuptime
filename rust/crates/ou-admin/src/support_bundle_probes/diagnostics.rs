//! PostgreSQL, ClickHouse, probe fleet, and TLS certificate diagnostics for support bundles.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::PgPool;

use crate::certificates::is_internal_record_domain;
use crate::global_probes_behind::{run_by, ProbeRunBy};
use crate::postgres_health::parse_duration_ms;
use crate::probe_behind::{read_global_probes_behind, BEHIND_ON_DEVICE_POLLS};
use crate::probe_fleet::{read_probe_fleet, to_bundle_json as fleet_to_bundle_json, Autoscaler};
use crate::text::js_trim;
use crate::tls_certificates::{
    certificate_lead_time_ms, read_certificate_order_failure, CertificateOrderFailure,
    TLS_EXPIRY_WARNING_DAYS,
};
use crate::AdminState;

use super::*;

// ---------------------------------------------------------------------------
// 6. `postgresDiagnostics` (`getPostgresDiagnostics`)
// ---------------------------------------------------------------------------

pub async fn postgres_diagnostics(pool: Option<&PgPool>) -> Value {
    let mut result = json!({
        "connected": false,
        "settings": [],
        "connections": null,
        "topTablesBySize": [],
    });
    let Some(pool) = pool else {
        return result;
    };

    let setting_rows = match sqlx::query(
        r#"SELECT name::text AS name, setting::text AS setting, unit::text AS unit
           FROM pg_settings
           WHERE name IN (
             'max_connections','shared_buffers','work_mem','maintenance_work_mem',
             'effective_cache_size','statement_timeout','idle_in_transaction_session_timeout',
             'autovacuum','autovacuum_max_workers','autovacuum_naptime',
             'max_parallel_workers','max_worker_processes','max_wal_size','server_version'
           )
           ORDER BY name ASC"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!("AdminHealth: failed to read Postgres diagnostics: {err}");
            return result;
        }
    };

    result["connected"] = json!(true);
    result["settings"] = Value::Array(
        setting_rows
            .iter()
            .map(|row| {
                json!({
                    "name": row.try_get::<String, _>("name").unwrap_or_default(),
                    "value": row.try_get::<String, _>("setting").unwrap_or_default(),
                    "unit": row.try_get::<Option<String>, _>("unit").ok().flatten(),
                })
            })
            .collect(),
    );

    if let Ok(Some(conn)) = sqlx::query(
        r#"SELECT
             count(*)::float8 AS total,
             (count(*) FILTER (WHERE state = 'active'))::float8 AS active,
             (count(*) FILTER (WHERE state = 'idle'))::float8 AS idle,
             (count(*) FILTER (WHERE state = 'idle in transaction'))::float8 AS idle_in_transaction,
             (count(*) FILTER (WHERE wait_event_type = 'Lock'))::float8 AS waiting_on_lock,
             COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - xact_start))), 0)::float8 AS longest_transaction_seconds,
             COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - query_start) FILTER (WHERE state = 'active'))), 0)::float8 AS longest_active_query_seconds,
             COALESCE(ROUND(EXTRACT(EPOCH FROM max(now() - state_change) FILTER (WHERE state = 'idle in transaction'))), 0)::float8 AS longest_idle_in_transaction_seconds
           FROM pg_stat_activity
           WHERE datname = current_database()"#,
    )
    .fetch_optional(pool)
    .await
    {
        result["connections"] = json!({
            "total": pg_num(&conn, "total"),
            "active": pg_num(&conn, "active"),
            "idle": pg_num(&conn, "idle"),
            "idleInTransaction": pg_num(&conn, "idle_in_transaction"),
            "waitingOnLock": pg_num(&conn, "waiting_on_lock"),
            "longestTransactionSeconds": pg_num(&conn, "longest_transaction_seconds"),
            "longestActiveQuerySeconds": pg_num(&conn, "longest_active_query_seconds"),
            "longestIdleInTransactionSeconds": pg_num(&conn, "longest_idle_in_transaction_seconds"),
        });
    }

    if let Ok(table_rows) = sqlx::query(
        r#"SELECT
             relname::text AS table_name,
             n_live_tup::float8 AS live_tuples,
             n_dead_tup::float8 AS dead_tuples,
             n_tup_upd::float8 AS updates,
             n_tup_hot_upd::float8 AS hot_updates,
             n_tup_ins::float8 AS inserts,
             n_tup_del::float8 AS deletes,
             last_autovacuum,
             last_autoanalyze,
             pg_total_relation_size(relid)::float8 AS total_bytes
           FROM pg_stat_user_tables
           ORDER BY pg_total_relation_size(relid) DESC
           LIMIT 20"#,
    )
    .fetch_all(pool)
    .await
    {
        result["topTablesBySize"] = Value::Array(
            table_rows
                .iter()
                .map(|row| {
                    json!({
                        "name": row.try_get::<String, _>("table_name").unwrap_or_default(),
                        "liveTuples": pg_num(row, "live_tuples"),
                        "deadTuples": pg_num(row, "dead_tuples"),
                        "updates": pg_num(row, "updates"),
                        "hotUpdates": pg_num(row, "hot_updates"),
                        "inserts": pg_num(row, "inserts"),
                        "deletes": pg_num(row, "deletes"),
                        "lastAutovacuum": pg_iso(row, "last_autovacuum"),
                        "lastAutoanalyze": pg_iso(row, "last_autoanalyze"),
                        "totalSizeInBytes": pg_num(row, "total_bytes"),
                    })
                })
                .collect(),
        );
    }

    result
}

// ---------------------------------------------------------------------------
// 7. `postgresClusterHealth` (`getPostgresClusterHealth`)
// ---------------------------------------------------------------------------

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

const PG_CLUSTER_CONNECTIONS_SQL: &str = r#"SELECT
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

const PG_CLUSTER_TABLE_SIZES_SQL: &str = r#"SELECT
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

fn pg_qualified_table_name(row: &PgRow) -> String {
    let schema: String = row.try_get("schemaname").unwrap_or_default();
    let table: String = row.try_get("relname").unwrap_or_default();
    format!("{schema}.{table}")
}

pub async fn postgres_cluster_health(pool: Option<&PgPool>) -> Value {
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
    let Some(pool) = pool else {
        return result;
    };
    if sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(pool)
        .await
        .is_err()
    {
        tracing::error!("AdminHealth: failed to read Postgres cluster health");
        return result;
    }
    result["connected"] = json!(true);

    if let Ok(Some(identity)) = sqlx::query(PG_IDENTITY_SQL).fetch_optional(pool).await {
        let in_recovery = pg_bool(&identity, "in_recovery");
        let role = if in_recovery { "standby" } else { "primary" };
        result["clusterName"] = pg_text(&identity, "cluster_name");
        result["serverVersion"] = pg_text(&identity, "server_version");
        result["isInRecovery"] = json!(in_recovery);
        result["role"] = json!(role);
        result["uptimeSeconds"] = pg_num(&identity, "uptime_seconds");
    }

    if let Ok(answer) = sqlx::query_scalar::<_, Value>(PG_REPLICATION_SQL)
        .fetch_one(pool)
        .await
    {
        result["replication"] = answer;
    }

    if let Ok(answer) = sqlx::query_scalar::<_, Value>(PG_SLOTS_SQL)
        .fetch_one(pool)
        .await
    {
        result["replicationSlots"] = answer;
    }

    if let Ok(Some(conn)) = sqlx::query(PG_CLUSTER_CONNECTIONS_SQL)
        .fetch_optional(pool)
        .await
    {
        result["connections"] = json!({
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
        });
    }

    if let Ok(Some(db)) = sqlx::query(PG_DATABASE_SQL).fetch_optional(pool).await {
        result["database"] = json!({
            "numBackends": pg_num(&db, "numbackends"),
            "xactCommit": pg_num(&db, "xact_commit"),
            "xactRollback": pg_num(&db, "xact_rollback"),
            "cacheHitRatio": pg_num(&db, "cache_hit_ratio"),
            "deadlocks": pg_num(&db, "deadlocks"),
            "conflicts": pg_num(&db, "conflicts"),
            "tempFiles": pg_num(&db, "temp_files"),
            "tempBytes": pg_num(&db, "temp_bytes"),
            "statsReset": pg_iso(&db, "stats_reset"),
        });
    }

    if let Ok(Some(wrap)) = sqlx::query(PG_WRAPAROUND_SQL).fetch_optional(pool).await {
        result["wraparound"] = json!({
            "maxXidAge": pg_num(&wrap, "max_xid_age"),
            "autovacuumFreezeMaxAge": pg_num(&wrap, "freeze_max_age"),
        });
    }

    if let Ok(rows) = sqlx::query(PG_DEAD_TUPLES_SQL).fetch_all(pool).await {
        result["topTablesByDeadTuples"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "name": pg_qualified_table_name(row),
                        "deadTuples": pg_num(row, "dead_tuples"),
                        "liveTuples": pg_num(row, "live_tuples"),
                        "lastAutovacuum": pg_iso(row, "last_autovacuum"),
                        "lastAutoanalyze": pg_iso(row, "last_autoanalyze"),
                        "totalSizeInBytes": pg_num(row, "total_bytes"),
                    })
                })
                .collect(),
        );
    }

    if let Ok(rows) = sqlx::query(PG_CLUSTER_TABLE_SIZES_SQL)
        .fetch_all(pool)
        .await
    {
        result["topTablesBySize"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "name": pg_qualified_table_name(row),
                        "totalSizeInBytes": pg_num(row, "total_bytes"),
                        "tableSizeInBytes": pg_num(row, "table_bytes"),
                        "indexSizeInBytes": pg_num(row, "index_bytes"),
                        "toastSizeInBytes": pg_num(row, "toast_bytes"),
                        "liveTuples": pg_num(row, "live_tuples"),
                        "deadTuples": pg_num(row, "dead_tuples"),
                    })
                })
                .collect(),
        );
    }

    result["databaseSizeInBytes"] = postgres_stats(Some(pool)).await["databaseSizeInBytes"].clone();
    result
}

// ---------------------------------------------------------------------------
// 8. `postgresSessionDiagnostics` (`getRedactedPostgresSessionDiagnostics`)
// ---------------------------------------------------------------------------

pub async fn postgres_session_diagnostics(state: &AdminState, now: DateTime<Utc>) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return Value::Null;
    };
    let expected = state.health_settings().postgres_health.session;
    let expected_lock_ms =
        expected.and_then(|s| (s.lock_timeout_ms > 0).then_some(s.lock_timeout_ms));
    let expected_stmt_ms =
        expected.and_then(|s| (s.statement_timeout_ms > 0).then_some(s.statement_timeout_ms));
    let expected_jit_off = expected.is_some_and(|s| s.disable_jit);
    let checked_at = iso(now);

    let read = async {
        let mut conn = pool.acquire().await?;
        let lock_timeout: String = sqlx::query_scalar("SHOW lock_timeout")
            .fetch_one(&mut *conn)
            .await?;
        let jit: String = sqlx::query_scalar("SHOW jit").fetch_one(&mut *conn).await?;
        let statement_timeout: String = sqlx::query_scalar("SHOW statement_timeout")
            .fetch_one(&mut *conn)
            .await?;
        let (role, database): (String, String) =
            sqlx::query_as("SELECT current_user::text, current_database()::text")
                .fetch_one(&mut *conn)
                .await?;
        Ok::<_, sqlx::Error>((lock_timeout, jit, statement_timeout, role, database))
    }
    .await;

    match read {
        Ok((lock_raw, jit_raw, stmt_raw, role, database)) => {
            let lock_timeout = lock_raw.trim().to_string();
            let lock_timeout_ms = parse_duration_ms(&lock_timeout);
            let jit = jit_raw.trim().to_ascii_lowercase();
            let statement_timeout = stmt_raw.trim().to_string();
            let statement_timeout_ms = parse_duration_ms(&statement_timeout);

            let lock_stripped = expected_lock_ms.is_some() && lock_timeout_ms == Some(0);
            let jit_stripped = expected_jit_off && jit == "on";
            let stmt_stripped = expected_stmt_ms.is_some() && statement_timeout_ms == Some(0);

            let esc_role = role.replace('"', "\"\"");
            let esc_db = database.replace('"', "\"\"");
            let mut warnings = Vec::new();
            if let (true, Some(exp)) = (lock_stripped, expected_lock_ms) {
                warnings.push(scrub_secrets_from_message(&format!(
                    "Postgres session lock_timeout is 0 (expected {exp}ms). A connection pooler such as PgBouncer in transaction mode likely stripped client startup parameters (ignore_startup_parameters in pgbouncer.ini). Enforce lock_timeout on the Postgres role so row-lock convoys cannot stall the pool: ALTER ROLE \"{esc_role}\" IN DATABASE \"{esc_db}\" SET lock_timeout = '{exp}ms';"
                )));
            }
            if jit_stripped {
                warnings.push(scrub_secrets_from_message(&format!(
                    "Postgres session jit is \"on\" (expected \"off\"). A connection pooler such as PgBouncer in transaction mode likely stripped libpq startup options (ignore_startup_parameters in pgbouncer.ini). Disable JIT on the Postgres role or database to avoid 170-270ms per-query compilation stalls: ALTER ROLE \"{esc_role}\" IN DATABASE \"{esc_db}\" SET jit = off;"
                )));
            }
            if let (true, Some(exp)) = (stmt_stripped, expected_stmt_ms) {
                warnings.push(scrub_secrets_from_message(&format!(
                    "Postgres session statement_timeout is 0 (expected {exp}ms). A connection pooler such as PgBouncer in transaction mode likely stripped client startup parameters (ignore_startup_parameters in pgbouncer.ini). Enforce statement_timeout on the Postgres role: ALTER ROLE \"{esc_role}\" IN DATABASE \"{esc_db}\" SET statement_timeout = '{exp}ms';"
                )));
            }

            json!({
                "checkedAt": checked_at,
                "lockTimeout": if lock_timeout.is_empty() { Value::Null } else { json!(lock_timeout) },
                "lockTimeoutMs": lock_timeout_ms,
                "expectedLockTimeoutMs": expected_lock_ms,
                "lockTimeoutStripped": lock_stripped,
                "jit": if jit.is_empty() { Value::Null } else { json!(jit) },
                "expectedJitOff": expected_jit_off,
                "jitStripped": jit_stripped,
                "statementTimeout": if statement_timeout.is_empty() { Value::Null } else { json!(statement_timeout) },
                "statementTimeoutMs": statement_timeout_ms,
                "expectedStatementTimeoutMs": expected_stmt_ms,
                "statementTimeoutStripped": stmt_stripped,
                "startupParametersStripped": lock_stripped || jit_stripped || stmt_stripped,
                "warnings": warnings,
                "error": null,
            })
        }
        Err(err) => json!({
            "checkedAt": checked_at,
            "lockTimeout": null,
            "lockTimeoutMs": null,
            "expectedLockTimeoutMs": expected_lock_ms,
            "lockTimeoutStripped": false,
            "jit": null,
            "expectedJitOff": expected_jit_off,
            "jitStripped": false,
            "statementTimeout": null,
            "statementTimeoutMs": null,
            "expectedStatementTimeoutMs": expected_stmt_ms,
            "statementTimeoutStripped": false,
            "startupParametersStripped": false,
            "warnings": [],
            "error": scrub_secrets_from_message(&err.to_string()),
        }),
    }
}

// ---------------------------------------------------------------------------
// 9. `clickhouseDiagnostics` (`getClickhouseDiagnostics`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum ChCell {
    Text,
    Number,
    Message,
    Time,
}

fn project_ch_row(row: &ChRow, fields: &[(&str, &str, ChCell)]) -> Value {
    let mut out = Map::new();
    for (key, col, cell) in fields {
        let value = match cell {
            ChCell::Text => json!(text_of(row.get(*col))),
            ChCell::Number => row.get(*col).map_or(Value::Null, to_number_or_null),
            ChCell::Message => match row.get(*col) {
                Some(Value::String(text)) if !text.is_empty() => json!(clip_chars(
                    &scrub_secrets_from_message(text),
                    CH_MESSAGE_MAX_LENGTH
                )),
                _ => Value::Null,
            },
            ChCell::Time => row.get(*col).map_or(Value::Null, to_iso_or_null),
        };
        out.insert((*key).to_string(), value);
    }
    Value::Object(out)
}

fn project_ch_rows(rows: &[ChRow], fields: &[(&str, &str, ChCell)]) -> Value {
    Value::Array(rows.iter().map(|row| project_ch_row(row, fields)).collect())
}

const CLUSTER_FIELDS: &[(&str, &str, ChCell)] = &[
    ("shardNum", "shard_num", ChCell::Number),
    ("replicaNum", "replica_num", ChCell::Number),
    ("hostName", "host_name", ChCell::Text),
    ("errorsCount", "errors_count", ChCell::Number),
    ("slowdownsCount", "slowdowns_count", ChCell::Number),
    (
        "estimatedRecoveryTime",
        "estimated_recovery_time",
        ChCell::Number,
    ),
];

const DDL_STATUS_FIELDS: &[(&str, &str, ChCell)] = &[
    ("host", "host", ChCell::Text),
    ("status", "status", ChCell::Text),
    ("count", "n", ChCell::Number),
];

const DDL_ITEM_FIELDS: &[(&str, &str, ChCell)] = &[
    ("entry", "entry", ChCell::Text),
    ("host", "host", ChCell::Text),
    ("status", "status", ChCell::Text),
    ("exceptionCode", "exception_code", ChCell::Number),
    ("exceptionText", "exception_text", ChCell::Message),
    ("queryDurationMs", "query_duration_ms", ChCell::Number),
];

const INSERT_TABLE_FIELDS: &[(&str, &str, ChCell)] = &[
    ("database", "database", ChCell::Text),
    ("table", "table", ChCell::Text),
    ("queueRows", "queue_rows", ChCell::Number),
    ("pendingFiles", "pending_files", ChCell::Number),
    ("pendingBytes", "pending_bytes", ChCell::Number),
    ("maxErrorCount", "max_error_count", ChCell::Number),
    ("lastExceptionTime", "last_exception_time", ChCell::Time),
];

const INSERT_ITEM_FIELDS: &[(&str, &str, ChCell)] = &[
    ("database", "database", ChCell::Text),
    ("table", "table", ChCell::Text),
    ("dataPath", "data_path", ChCell::Text),
    ("isBlocked", "is_blocked", ChCell::Number),
    ("errorCount", "error_count", ChCell::Number),
    ("lastException", "last_exception", ChCell::Message),
    ("lastExceptionTime", "last_exception_time", ChCell::Time),
    ("dataFiles", "data_files", ChCell::Number),
    (
        "dataCompressedBytes",
        "data_compressed_bytes",
        ChCell::Number,
    ),
];

const UNHEALTHY_REPLICA_FIELDS: &[(&str, &str, ChCell)] = &[
    ("database", "database", ChCell::Text),
    ("table", "table", ChCell::Text),
    ("isReadonly", "is_readonly", ChCell::Number),
    ("isSessionExpired", "is_session_expired", ChCell::Number),
    ("absoluteDelay", "absolute_delay", ChCell::Number),
    ("queueSize", "queue_size", ChCell::Number),
    ("totalReplicas", "total_replicas", ChCell::Number),
    ("activeReplicas", "active_replicas", ChCell::Number),
];

const REPLICATION_QUEUE_FIELDS: &[(&str, &str, ChCell)] = &[
    ("database", "database", ChCell::Text),
    ("table", "table", ChCell::Text),
    ("count", "n", ChCell::Number),
    ("maxTries", "max_tries", ChCell::Number),
    ("maxPostponed", "max_postponed", ChCell::Number),
];

const KEEPER_CONNECTION_FIELDS: &[(&str, &str, ChCell)] = &[
    ("name", "name", ChCell::Text),
    ("host", "host", ChCell::Text),
    ("isExpired", "is_expired", ChCell::Number),
    (
        "sessionUptimeSeconds",
        "session_uptime_elapsed_seconds",
        ChCell::Number,
    ),
    ("keeperApiVersion", "keeper_api_version", ChCell::Number),
];

fn classify_disk_tier(disk_name: &str, disk_type: &str) -> &'static str {
    let kind = disk_type.trim().to_lowercase();
    let name = disk_name.trim().to_lowercase();
    if kind.contains("cache") {
        return "cache";
    }
    if matches!(
        kind.as_str(),
        "s3" | "s3_plain"
            | "s3_plain_rewritable"
            | "object_storage"
            | "azure_blob_storage"
            | "gcs"
            | "hdfs"
            | "web"
    ) || kind.contains("s3")
        || kind.contains("object")
        || kind.contains("azure")
        || kind.contains("gcs")
    {
        return "cold";
    }
    if kind == "local" && name.contains("cache") {
        return "cache";
    }
    "hot"
}

fn space_bytes(value: Option<&Value>, tier: &str) -> Option<f64> {
    let parsed = value.and_then(number_of)?;
    if parsed < 0.0
        || (tier == "cold" && (parsed == 0.0 || parsed >= REMOTE_UNBOUNDED_SPACE_THRESHOLD))
    {
        return None;
    }
    Some(parsed)
}

fn row_name(row: &ChRow, field: &str) -> Option<String> {
    row.get(field)
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

fn build_tiered_storage_summary(
    disk_rows: &[ChRow],
    policy_rows: &[ChRow],
    per_node_part_rows: &[ChRow],
    cluster_part_rows: &[ChRow],
) -> Value {
    let mut parts_by_host_disk: HashMap<String, (f64, f64)> = HashMap::new();
    for row in per_node_part_rows {
        let Some(disk_name) = row_name(row, "disk_name") else {
            continue;
        };
        let host = row_name(row, "host").unwrap_or_else(|| "local".to_string());
        let entry = parts_by_host_disk
            .entry(format!("{}::{disk_name}", normalize_host_label(&host)))
            .or_insert((0.0, 0.0));
        entry.0 += row.get("bytes_on_disk").and_then(number_of).unwrap_or(0.0);
        entry.1 += row.get("parts").and_then(number_of).unwrap_or(0.0);
    }

    struct DiskEntry {
        host: String,
        name: String,
        tier: &'static str,
        free: Option<f64>,
        total: Option<f64>,
        bytes_on_disk: f64,
        json: Value,
    }

    let mut disks: Vec<DiskEntry> = Vec::new();
    let mut tier_by_disk: HashMap<String, &'static str> = HashMap::new();
    let mut seen_disks: HashSet<String> = HashSet::new();
    for row in disk_rows {
        let Some(name) = row_name(row, "name") else {
            continue;
        };
        let kind = row_name(row, "type").unwrap_or_else(|| "local".to_string());
        let host = row_name(row, "host").unwrap_or_else(|| "local".to_string());
        let tier = classify_disk_tier(&name, &kind);
        let (bytes_on_disk, parts) = parts_by_host_disk
            .get(&format!("{}::{name}", normalize_host_label(&host)))
            .copied()
            .unwrap_or((0.0, 0.0));
        seen_disks.insert(name.clone());
        tier_by_disk.entry(name.clone()).or_insert(tier);
        let cache_path = row
            .get("cache_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(scrub_clickhouse_disk_path);
        let free = space_bytes(row.get("free_space"), tier);
        let total = space_bytes(row.get("total_space"), tier);
        disks.push(DiskEntry {
            json: json!({
                "host": host,
                "name": name,
                "type": kind,
                "tier": tier,
                "path": scrub_clickhouse_disk_path(&text_of(row.get("path"))),
                "cachePath": cache_path,
                "bytesOnDisk": js_number(bytes_on_disk),
                "activeParts": js_number(parts),
                "freeInBytes": free.map_or(Value::Null, js_number),
                "totalInBytes": total.map_or(Value::Null, js_number),
                "keepFreeInBytes": row.get("keep_free_space").map_or(Value::Null, to_number_or_null),
            }),
            host,
            name,
            tier,
            free,
            total,
            bytes_on_disk,
        });
    }

    let mut policies: Vec<(String, Vec<String>, Option<f64>, Value)> = Vec::new();
    let mut policies_seen: HashSet<String> = HashSet::new();
    for row in policy_rows {
        let Some(policy_name) = row_name(row, "policy_name") else {
            continue;
        };
        let volume_name = text_of(row.get("volume_name"));
        if !policies_seen.insert(format!("{policy_name}::{volume_name}")) {
            continue;
        }
        let policy_disks: Vec<String> = match row.get("disks") {
            Some(Value::Array(items)) => items.iter().map(|item| text_of(Some(item))).collect(),
            Some(Value::String(text)) => text
                .split(',')
                .map(str::trim)
                .filter(|disk| !disk.is_empty())
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        let move_factor = row.get("move_factor").and_then(number_of);
        policies.push((
            policy_name.clone(),
            policy_disks.clone(),
            move_factor,
            json!({
                "policyName": policy_name,
                "volumeName": volume_name,
                "volumePriority": row.get("volume_priority").map_or(Value::Null, to_number_or_null),
                "disks": policy_disks,
                "moveFactor": move_factor.map_or(Value::Null, js_number),
            }),
        ));
    }

    let has_object_storage = disks.iter().any(|d| d.tier == "cold");
    let mut hot_bytes = 0.0;
    let mut cold_bytes = 0.0;
    let valid_cluster_rows: Vec<&ChRow> = cluster_part_rows
        .iter()
        .filter(|row| row_name(row, "disk_name").is_some())
        .collect();
    if valid_cluster_rows.is_empty() {
        for disk in &disks {
            match disk.tier {
                "cold" => cold_bytes += disk.bytes_on_disk,
                "hot" => hot_bytes += disk.bytes_on_disk,
                _ => {}
            }
        }
    } else {
        for row in valid_cluster_rows {
            let bytes = row.get("bytes_on_disk").and_then(number_of).unwrap_or(0.0);
            let tier = row_name(row, "disk_name")
                .and_then(|d| tier_by_disk.get(&d).copied())
                .unwrap_or("hot");
            match tier {
                "cold" => cold_bytes += bytes,
                "hot" => hot_bytes += bytes,
                _ => {}
            }
        }
    }

    let mut cache_used = 0.0;
    let mut cache_total = 0.0;
    let mut has_cache_metrics = false;
    for disk in &disks {
        if let (Some(total), Some(free)) = (disk.total, disk.free) {
            if disk.tier == "cache" && total > 0.0 {
                has_cache_metrics = true;
                cache_total += total;
                cache_used += (total - free).max(0.0);
            }
        }
    }

    let mut warnings: Vec<Value> = Vec::new();
    if has_object_storage {
        let mut move_factor_by_hot_disk: BTreeMap<String, f64> = BTreeMap::new();
        for (policy_name, policy_disks, move_factor, _) in &policies {
            for disk_name in policy_disks {
                if !seen_disks.contains(disk_name) {
                    warnings.push(json!({
                        "code": "cold-disk-unavailable",
                        "diskName": disk_name,
                        "host": "cluster",
                        "message": format!(
                            "Storage policy \"{policy_name}\" references disk \"{disk_name}\", which is not reported in system.disks."
                        ),
                    }));
                } else if let Some(factor) = move_factor
                    .filter(|factor| *factor > 0.0 && *factor < 1.0)
                    .filter(|_| tier_by_disk.get(disk_name) == Some(&"hot"))
                {
                    let prev = move_factor_by_hot_disk
                        .get(disk_name)
                        .copied()
                        .unwrap_or(0.0);
                    move_factor_by_hot_disk.insert(disk_name.clone(), prev.max(factor));
                }
            }
        }
        for disk in &disks {
            let (Some(total), Some(free)) = (disk.total, disk.free) else {
                continue;
            };
            if disk.tier != "hot" || total <= 0.0 {
                continue;
            }
            let threshold = move_factor_by_hot_disk
                .get(&disk.name)
                .copied()
                .unwrap_or(0.15);
            let free_ratio = free / total;
            if free_ratio <= threshold {
                warnings.push(json!({
                    "code": "hot-disk-near-move-threshold",
                    "diskName": disk.name,
                    "host": disk.host,
                    "message": format!(
                        "Hot disk \"{}\" on {} has {}% free space (move threshold {}%).",
                        disk.name,
                        disk.host,
                        (free_ratio * 100.0).round(),
                        (threshold * 100.0).round()
                    ),
                }));
            }
        }
    }

    json!({
        "hasObjectStorage": has_object_storage,
        "hotBytesInBytes": js_number(hot_bytes),
        "coldBytesInBytes": js_number(cold_bytes),
        "cacheUsedInBytes": if has_cache_metrics { js_number(cache_used) } else { Value::Null },
        "cacheTotalInBytes": if has_cache_metrics { js_number(cache_total) } else { Value::Null },
        "disks": disks.into_iter().map(|d| d.json).collect::<Vec<_>>(),
        "policies": policies.into_iter().map(|p| p.3).collect::<Vec<_>>(),
        "warnings": warnings,
    })
}

async fn clickhouse_tiered_storage(
    client: &ClickHouseClient,
    cluster_name: &str,
    database: &str,
) -> Value {
    let cluster = literal(cluster_name);
    let database = literal(database);
    let disk_rows = ch_first_answer(
        client,
        &[
            format!("SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type, cache_path FROM clusterAllReplicas('{cluster}', system.disks) ORDER BY host ASC, name ASC"),
            format!("SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type FROM clusterAllReplicas('{cluster}', system.disks) ORDER BY host ASC, name ASC"),
            "SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type, cache_path FROM system.disks ORDER BY name ASC".to_string(),
            "SELECT hostName() AS host, name, path, free_space, total_space, keep_free_space, type FROM system.disks ORDER BY name ASC".to_string(),
        ],
    )
    .await
    .unwrap_or_default();
    let policy_rows = ch_probe(
        client,
        "SELECT policy_name, volume_name, volume_priority, disks, move_factor FROM system.storage_policies ORDER BY policy_name ASC, volume_priority ASC",
        "system.storage_policies",
    )
    .await
    .unwrap_or_default();
    let per_node_part_rows = ch_first_answer(
        client,
        &[
            format!("SELECT hostName() AS host, disk_name, sum(bytes_on_disk) AS bytes_on_disk, count() AS parts FROM clusterAllReplicas('{cluster}', system.parts) WHERE active AND database = '{database}' GROUP BY host, disk_name"),
            format!("SELECT hostName() AS host, disk_name, sum(bytes_on_disk) AS bytes_on_disk, count() AS parts FROM system.parts WHERE active AND database = '{database}' GROUP BY host, disk_name"),
        ],
    )
    .await
    .unwrap_or_default();
    let cluster_part_rows = ch_probe(
        client,
        &format!("SELECT disk_name, sum(bytes_on_disk) AS bytes_on_disk FROM cluster('{cluster}', system.parts) WHERE active AND database = '{database}' GROUP BY disk_name"),
        "per-shard ClickHouse disk bytes",
    )
    .await
    .unwrap_or_default();
    build_tiered_storage_summary(
        &disk_rows,
        &policy_rows,
        &per_node_part_rows,
        &cluster_part_rows,
    )
}

pub async fn clickhouse_diagnostics(
    client: Option<&ClickHouseClient>,
    cluster_name: &str,
) -> Value {
    let mut result = json!({
        "connected": false,
        "serverSettings": [],
        "sessionSettings": [],
        "mutations": { "total": null, "unfinished": null, "failed": null, "items": [] },
        "activeMerges": null,
        "topTablesByParts": [],
        "clusterHealth": {
            "clusterName": null,
            "clusters": [],
            "distributedDdlQueue": { "unfinished": null, "byStatus": [], "items": [] },
            "distributedInsertQueue": { "tables": [], "items": [] },
            "unhealthyReplicas": [],
            "replicationQueue": [],
            "keeperConnection": [],
            "tieredStorage": {
                "hasObjectStorage": false,
                "hotBytesInBytes": 0,
                "coldBytesInBytes": 0,
                "cacheUsedInBytes": null,
                "cacheTotalInBytes": null,
                "disks": [],
                "policies": [],
                "warnings": [],
            },
        },
    });
    let Some(client) = client else {
        return result;
    };
    if ch_rows(client, "SELECT 1 AS ok").await.is_err() {
        return result;
    }
    result["connected"] = json!(true);

    if let Some(rows) = ch_probe(
        client,
        "SELECT name, value FROM system.server_settings WHERE name IN ('max_concurrent_queries','max_concurrent_select_queries','max_server_memory_usage','background_pool_size') ORDER BY name ASC",
        "system.server_settings",
    )
    .await
    {
        result["serverSettings"] = Value::Array(
            rows.iter()
                .map(|r| json!({ "name": text_of(r.get("name")), "value": text_of(r.get("value")) }))
                .collect(),
        );
    }

    if let Some(rows) = ch_probe(
        client,
        "SELECT name, value FROM system.settings WHERE name IN ('max_threads','max_memory_usage','max_execution_time','max_bytes_before_external_group_by') ORDER BY name ASC",
        "system.settings",
    )
    .await
    {
        result["sessionSettings"] = Value::Array(
            rows.iter()
                .map(|r| json!({ "name": text_of(r.get("name")), "value": text_of(r.get("value")) }))
                .collect(),
        );
    }

    // Mutations (NEVER selects `command` column — may contain row literals).
    let summary_rows = ch_probe(
        client,
        "SELECT count() AS total, countIf(is_done = 0) AS unfinished, countIf(latest_fail_reason != '') AS failed FROM system.mutations",
        "system.mutations summary",
    )
    .await;
    let item_rows = ch_probe(
        client,
        "SELECT database, table, mutation_id, is_done, parts_to_do, toString(create_time) AS create_time, toString(latest_fail_time) AS latest_fail_time, latest_fail_reason FROM system.mutations WHERE is_done = 0 OR latest_fail_reason != '' ORDER BY create_time ASC LIMIT 50",
        "system.mutations items",
    )
    .await;
    if summary_rows.is_some() || item_rows.is_some() {
        let summary = summary_rows.as_deref().and_then(|r| r.first());
        let items: Vec<Value> = item_rows
            .unwrap_or_default()
            .iter()
            .map(|row| {
                let reason = row
                    .get("latest_fail_reason")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| clip_chars(&scrub_secrets_from_message(s), CH_MESSAGE_MAX_LENGTH));
                json!({
                    "database": text_of(row.get("database")),
                    "table": text_of(row.get("table")),
                    "mutationId": text_of(row.get("mutation_id")),
                    "isDone": row.get("is_done").map_or(Value::Null, to_number_or_null),
                    "partsToDo": row.get("parts_to_do").map_or(Value::Null, to_number_or_null),
                    "createTime": row.get("create_time").map_or(Value::Null, to_iso_or_null),
                    "latestFailTime": row.get("latest_fail_time").map_or(Value::Null, to_iso_or_null),
                    "latestFailReason": reason,
                })
            })
            .collect();
        result["mutations"] = json!({
            "total": summary.and_then(|s| s.get("total")).map_or(Value::Null, to_number_or_null),
            "unfinished": summary.and_then(|s| s.get("unfinished")).map_or(Value::Null, to_number_or_null),
            "failed": summary.and_then(|s| s.get("failed")).map_or(Value::Null, to_number_or_null),
            "items": items,
        });
    }

    if let Some(rows) = ch_probe(
        client,
        "SELECT count() AS merges FROM system.merges",
        "system.merges",
    )
    .await
    {
        result["activeMerges"] = rows
            .first()
            .and_then(|r| r.get("merges"))
            .map_or(Value::Null, to_number_or_null);
    }

    if let Some(rows) = ch_probe(
        client,
        "SELECT table, count() AS parts, sum(rows) AS rows, sum(bytes_on_disk) AS bytes FROM system.parts WHERE active GROUP BY table ORDER BY parts DESC LIMIT 15",
        "system.parts topTablesByParts",
    )
    .await
    {
        result["topTablesByParts"] = Value::Array(
            rows.iter()
                .map(|row| {
                    json!({
                        "name": text_of(row.get("table")),
                        "parts": row.get("parts").map_or(Value::Null, to_number_or_null),
                        "rows": row.get("rows").map_or(Value::Null, to_number_or_null),
                        "sizeInBytes": row.get("bytes").map_or(Value::Null, to_number_or_null),
                    })
                })
                .collect(),
        );
    }

    // Cluster health.
    let cluster = literal(cluster_name);
    let mut cluster_health = result["clusterHealth"].take();
    cluster_health["clusterName"] = json!(cluster_name);

    let data_rows = ch_probe(
        client,
        &format!("SELECT hostName() AS host, sum(bytes_on_disk) AS data_bytes FROM clusterAllReplicas('{cluster}', system.parts) WHERE active GROUP BY host"),
        "per-node ClickHouse data size",
    )
    .await
    .unwrap_or_default();
    let disk_rows = ch_probe(
        client,
        &format!("SELECT hostName() AS host, sum(free_space) AS free, sum(total_space) AS total FROM clusterAllReplicas('{cluster}', system.disks) GROUP BY host"),
        "per-node ClickHouse disk capacity",
    )
    .await
    .unwrap_or_default();
    let mut storage_by_host: HashMap<String, (Value, Value, Value)> = HashMap::new();
    for row in &data_rows {
        let host = normalize_host_label(&text_of(row.get("host")));
        storage_by_host
            .entry(host)
            .or_insert((Value::Null, Value::Null, Value::Null))
            .0 = row.get("data_bytes").map_or(Value::Null, to_number_or_null);
    }
    for row in &disk_rows {
        let host = normalize_host_label(&text_of(row.get("host")));
        let entry = storage_by_host
            .entry(host)
            .or_insert((Value::Null, Value::Null, Value::Null));
        entry.1 = row.get("free").map_or(Value::Null, to_number_or_null);
        entry.2 = row.get("total").map_or(Value::Null, to_number_or_null);
    }

    if let Some(cluster_rows) = ch_probe(
        client,
        &format!("SELECT shard_num, replica_num, host_name, errors_count, slowdowns_count, estimated_recovery_time FROM system.clusters WHERE cluster = '{cluster}' ORDER BY shard_num ASC, replica_num ASC"),
        "system.clusters",
    )
    .await
    {
        let clusters: Vec<Value> = cluster_rows
            .iter()
            .map(|row| {
                let mut entry = project_ch_row(row, CLUSTER_FIELDS);
                let host = normalize_host_label(&text_of(row.get("host_name")));
                let (data, free, total) = storage_by_host
                    .get(&host)
                    .cloned()
                    .unwrap_or((Value::Null, Value::Null, Value::Null));
                entry["dataSizeInBytes"] = data;
                entry["diskFreeInBytes"] = free;
                entry["diskTotalInBytes"] = total;
                entry
            })
            .collect();
        cluster_health["clusters"] = Value::Array(clusters);
    }

    let ddl_status = ch_probe(
        client,
        "SELECT host, status, count() AS n FROM system.distributed_ddl_queue WHERE status != 'Finished' GROUP BY host, status ORDER BY host ASC",
        "system.distributed_ddl_queue status",
    )
    .await;
    let ddl_items = ch_probe(
        client,
        "SELECT entry, host, status, exception_code, exception_text, query_duration_ms FROM system.distributed_ddl_queue WHERE status != 'Finished' ORDER BY entry ASC LIMIT 50",
        "system.distributed_ddl_queue items",
    )
    .await;
    if let Some((by_status, items)) = ddl_status.zip(ddl_items) {
        let unfinished: f64 = by_status
            .iter()
            .filter_map(|row| row.get("n").and_then(number_of))
            .sum();
        cluster_health["distributedDdlQueue"] = json!({
            "unfinished": js_number(unfinished),
            "byStatus": project_ch_rows(&by_status, DDL_STATUS_FIELDS),
            "items": project_ch_rows(&items, DDL_ITEM_FIELDS),
        });
    }

    let insert_tables = ch_probe(
        client,
        "SELECT database, table, count() AS queue_rows, sum(data_files) AS pending_files, sum(data_compressed_bytes) AS pending_bytes, max(error_count) AS max_error_count, toString(max(last_exception_time)) AS last_exception_time FROM system.distribution_queue GROUP BY database, table ORDER BY pending_files DESC, pending_bytes DESC LIMIT 50",
        "system.distribution_queue tables",
    )
    .await;
    let insert_items = ch_probe(
        client,
        "SELECT database, table, data_path, is_blocked, error_count, substring(last_exception, 1, 1000) AS last_exception, toString(last_exception_time) AS last_exception_time, data_files, data_compressed_bytes FROM system.distribution_queue ORDER BY data_files DESC, data_compressed_bytes DESC LIMIT 50",
        "system.distribution_queue items",
    )
    .await;
    if let Some((tables, items)) = insert_tables.zip(insert_items) {
        cluster_health["distributedInsertQueue"] = json!({
            "tables": project_ch_rows(&tables, INSERT_TABLE_FIELDS),
            "items": project_ch_rows(&items, INSERT_ITEM_FIELDS),
        });
    }

    put(
        &mut cluster_health,
        "unhealthyReplicas",
        ch_probe(
            client,
            "SELECT database, table, is_readonly, is_session_expired, absolute_delay, queue_size, total_replicas, active_replicas FROM system.replicas WHERE is_readonly OR is_session_expired OR active_replicas < total_replicas OR absolute_delay > 60 ORDER BY absolute_delay DESC LIMIT 50",
            "system.replicas",
        )
        .await
        .map(|rows| project_ch_rows(&rows, UNHEALTHY_REPLICA_FIELDS)),
    );
    put(
        &mut cluster_health,
        "replicationQueue",
        ch_probe(
            client,
            "SELECT database, table, count() AS n, max(num_tries) AS max_tries, max(num_postponed) AS max_postponed FROM system.replication_queue GROUP BY database, table ORDER BY n DESC LIMIT 20",
            "system.replication_queue",
        )
        .await
        .map(|rows| project_ch_rows(&rows, REPLICATION_QUEUE_FIELDS)),
    );
    put(
        &mut cluster_health,
        "keeperConnection",
        ch_probe(
            client,
            "SELECT name, host, is_expired, session_uptime_elapsed_seconds, keeper_api_version FROM system.zookeeper_connection",
            "system.zookeeper_connection",
        )
        .await
        .map(|rows| project_ch_rows(&rows, KEEPER_CONNECTION_FIELDS)),
    );
    cluster_health["tieredStorage"] =
        clickhouse_tiered_storage(client, cluster_name, client.database()).await;
    result["clusterHealth"] = cluster_health;
    result
}

// ---------------------------------------------------------------------------
// 10. `clickhouseTelemetryIngestion` (`getTelemetryIngestionBySignal`)
// ---------------------------------------------------------------------------

pub async fn clickhouse_telemetry_ingestion(
    client: Option<&ClickHouseClient>,
    cluster_name: &str,
) -> Value {
    let Some(client) = client else {
        return json!({ "connected": false, "tables": [] });
    };
    if ch_rows(client, "SELECT 1 AS ok").await.is_err() {
        return json!({ "connected": false, "tables": [] });
    }
    let database = client.database();
    let cluster_lit = literal(cluster_name);
    let db_lit = literal(database);
    let storage_tables = TELEMETRY_INGESTION_SIGNALS
        .iter()
        .map(|(_, table, _)| format!("'{}'", literal(&format!("{table}Local"))))
        .collect::<Vec<_>>()
        .join(", ");

    let size_rows = ch_first_answer(
        client,
        &[
            format!("SELECT table, sum(data_uncompressed_bytes) AS uncompressed_bytes FROM cluster('{cluster_lit}', system.parts) WHERE active AND database = '{db_lit}' AND table IN ({storage_tables}) GROUP BY table"),
            format!("SELECT table, sum(data_uncompressed_bytes) AS uncompressed_bytes FROM system.parts WHERE active AND database = '{db_lit}' AND table IN ({storage_tables}) GROUP BY table"),
        ],
    )
    .await
    .unwrap_or_default();

    let sizes: HashMap<String, Value> = size_rows
        .iter()
        .map(|row| {
            (
                text_of(row.get("table")),
                row.get("uncompressed_bytes")
                    .map_or(Value::Null, to_number_or_null),
            )
        })
        .collect();

    let mut tables = Vec::with_capacity(TELEMETRY_INGESTION_SIGNALS.len());
    for (telemetry_type, table, time_col) in TELEMETRY_INGESTION_SIGNALS {
        let col = quote_ch_identifier(time_col);
        let sql = format!(
            "SELECT countIf({col} >= now() - INTERVAL 1 MINUTE) AS last_minute, countIf({col} >= now() - INTERVAL 1 HOUR) AS last_hour, count() AS last_day FROM {}.{} WHERE {col} >= now() - INTERVAL 1 DAY AND {col} <= now()",
            quote_ch_identifier(database),
            quote_ch_identifier(table)
        );
        let counts = ch_probe(client, &sql, &format!("telemetry ingestion for {table}")).await;
        let available = counts.is_some();
        let row = counts
            .and_then(|rows| rows.into_iter().next())
            .unwrap_or_default();
        let uncompressed = sizes
            .get(&format!("{table}Local"))
            .cloned()
            .unwrap_or(Value::Null);
        tables.push(json!({
            "telemetryType": telemetry_type,
            "table": table,
            "lastMinute": row.get("last_minute").map_or(Value::Null, to_number_or_null),
            "lastHour": row.get("last_hour").map_or(Value::Null, to_number_or_null),
            "lastDay": row.get("last_day").map_or(Value::Null, to_number_or_null),
            "uncompressedBytes": uncompressed,
            "available": available,
        }));
    }

    json!({
        "connected": true,
        "tables": tables,
    })
}

// ---------------------------------------------------------------------------
// 11. `probeFleetDiagnostics` (`readProbeFleetDiagnostics`)
// ---------------------------------------------------------------------------

pub async fn probe_fleet_diagnostics(state: &AdminState, now: DateTime<Utc>) -> Value {
    let (Some(pool), Some(valkey)) = (
        state.postgres_pool(),
        state.cache_backend().and_then(|c| c.as_valkey()),
    ) else {
        return Value::Null;
    };
    match read_probe_fleet(pool, valkey, now).await {
        Ok(fleet) => fleet_to_bundle_json(&fleet),
        Err(err) => {
            tracing::error!(
                "AdminHealth: could not read probe fleet diagnostics for the support bundle: {err}"
            );
            Value::Null
        }
    }
}

// ---------------------------------------------------------------------------
// 12. `globalProbesBehind` (`readGlobalProbesBehind`)
// ---------------------------------------------------------------------------

pub async fn global_probes_behind_section(state: &AdminState, now: DateTime<Utc>) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return json!([]);
    };
    let behind_list = match read_global_probes_behind(pool).await {
        Ok(list) => list,
        Err(err) => {
            tracing::error!(
                "AdminHealth: could not read global probes behind for the support bundle: {err}"
            );
            return json!([]);
        }
    };
    if behind_list.is_empty() {
        return json!([]);
    }

    let fleet_by_id: HashMap<String, Vec<crate::probe_fleet::ReplicaDiagnostics>> =
        match state.cache_backend().and_then(|c| c.as_valkey()) {
            Some(valkey) => read_probe_fleet(pool, valkey, now)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|probe| (probe.probe_id, probe.replicas))
                .collect(),
            None => HashMap::new(),
        };

    let mut out = Vec::with_capacity(behind_list.len());
    for behind in behind_list {
        let mut item = Map::new();
        item.insert("id".to_string(), json!(behind.id.to_string()));
        item.insert("name".to_string(), json!(behind.name));
        item.insert("since".to_string(), json!(iso(behind.since)));
        item.insert("work".to_string(), json!(behind.work));
        if let Some(by_ms) = behind.behind_by_ms {
            item.insert("behindByMs".to_string(), json!(by_ms));
        }

        if let Some(replicas) = fleet_by_id.get(&behind.id.to_string()) {
            let (prefix, probe_run_by) = run_by(replicas, now);
            if let Some(prefix) = prefix {
                item.insert("configEnvPrefix".to_string(), json!(prefix));
            }
            match probe_run_by {
                ProbeRunBy::Chart { helm, running } => {
                    let autoscaler = match helm.autoscaler {
                        Autoscaler::None => "none",
                        Autoscaler::Keda => "keda",
                        Autoscaler::Hpa => "hpa",
                    };
                    item.insert(
                        "helm".to_string(),
                        json!({
                            "valuesPath": helm.values_path,
                            "autoscaler": autoscaler,
                            "maxReplicas": helm.max_replicas,
                            "running": running,
                        }),
                    );
                }
                ProbeRunBy::NotTheChart => {
                    item.insert("helm".to_string(), Value::Null);
                }
                ProbeRunBy::Unknown => {}
            }
        }

        if behind.work == BEHIND_ON_DEVICE_POLLS {
            if let Some(source) = state.device_poll_capacity_source() {
                if let Some(cap) = source.capacity(behind.id).await {
                    item.insert(
                        "capacity".to_string(),
                        json!({
                            "verdict": if cap.is_catching_up { "CatchingUp" } else { "NeedsMore" },
                            "deviceCount": cap.device_count,
                            "pollsDuePerMinute": js_number(cap.polls_due_per_minute),
                            "pollsPerMinute": js_number(cap.polls_per_minute),
                            "suggestedCopies": cap.suggested_copies,
                            "suggestedPollsAtOnceEach": cap.suggested_polls_at_once_each,
                        }),
                    );
                }
            }
        }

        out.push(Value::Object(item));
    }

    Value::Array(out)
}

// ---------------------------------------------------------------------------
// 13. `tlsCertificates` (`serializeTlsCertificateSummary(readTlsCertificateExpirySummary())`)
// ---------------------------------------------------------------------------

struct TlsDiagnosticItem {
    domain: String,
    is_primary_host: bool,
    expires_at: DateTime<Utc>,
    days_until_expiry: i64,
    status: &'static str,
    recent_order_failures: f64,
    last_order_error: Option<String>,
    last_order_cause: Option<String>,
    last_order_failed_at: Option<DateTime<Utc>>,
}

impl TlsDiagnosticItem {
    fn to_json(&self) -> Value {
        json!({
            "domain": self.domain,
            "isPrimaryHost": self.is_primary_host,
            "expiresAt": iso(self.expires_at),
            "daysUntilExpiry": self.days_until_expiry,
            "status": self.status,
            "recentOrderFailures": js_number(self.recent_order_failures),
            "lastOrderError": self
                .last_order_error
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(scrub_secrets_from_message),
            "lastOrderCause": self.last_order_cause,
            "lastOrderFailedAt": self.last_order_failed_at.map(iso),
        })
    }
}

pub async fn tls_certificates_summary(state: &AdminState, now: DateTime<Utc>) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return Value::Null;
    };
    let tls_settings = &state.health_settings().tls_certificates;
    let primary_host_domain = {
        let d = tls_settings.host_domain();
        (!d.is_empty()).then_some(d)
    };

    type AcmeCertificateRow = (Option<String>, Option<DateTime<Utc>>, Option<DateTime<Utc>>);
    let rows: Vec<AcmeCertificateRow> = match sqlx::query_as(
        r#"SELECT "domain", "expiresAt", "issuedAt"
           FROM "AcmeCertificate"
           WHERE "deletedAt" IS NULL
           ORDER BY "expiresAt" ASC NULLS LAST"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                "AdminHealth: could not read TLS certificate summary for the support bundle: {err}"
            );
            return Value::Null;
        }
    };

    // Deduplicate by normalized lowercase domain, keeping the certificate that expires latest.
    let mut latest_by_domain: HashMap<String, (DateTime<Utc>, Option<DateTime<Utc>>)> =
        HashMap::new();
    for (row_domain, expires_at, issued_at) in rows {
        let normalized = js_trim(row_domain.as_deref().unwrap_or_default()).to_lowercase();
        let Some(expires_at) = expires_at else {
            continue;
        };
        if normalized.is_empty() || is_internal_record_domain(&normalized) {
            continue;
        }
        let replace = latest_by_domain
            .get(&normalized)
            .is_none_or(|(existing, _)| expires_at > *existing);
        if replace {
            latest_by_domain.insert(normalized, (expires_at, issued_at));
        }
    }

    let host_without_cert = primary_host_domain
        .as_ref()
        .filter(|d| {
            tls_settings.is_provisioning_ssl
                && !is_internal_record_domain(d)
                && !latest_by_domain.contains_key(*d)
        })
        .cloned();

    let mut failures_by_domain: HashMap<String, CertificateOrderFailure> = HashMap::new();
    if let Some(cache) = state.cache_backend() {
        let mut failure_domains: Vec<String> = latest_by_domain.keys().cloned().collect();
        if let Some(ref host_domain) = host_without_cert {
            failure_domains.push(host_domain.clone());
        }
        for domain in failure_domains {
            if let Some(failure) = read_certificate_order_failure(cache.as_ref(), &domain).await {
                failures_by_domain.insert(domain, failure);
            }
        }
    }

    let warning_window_ms = (TLS_EXPIRY_WARNING_DAYS * DAY_IN_MS) as f64;
    let mut items: Vec<TlsDiagnosticItem> = latest_by_domain
        .into_iter()
        .map(|(domain, (expires_at, issued_at))| {
            let ms_left = (expires_at - now).num_milliseconds();
            let days_until_expiry = ms_left.div_euclid(DAY_IN_MS);
            let lead_ms = certificate_lead_time_ms(warning_window_ms, issued_at, expires_at);
            let status = if ms_left <= 0 {
                "expired"
            } else if (ms_left as f64) <= lead_ms {
                "expiring_soon"
            } else {
                "healthy"
            };
            let failure = failures_by_domain.get(&domain);
            let is_primary_host = primary_host_domain.as_deref() == Some(domain.as_str());
            TlsDiagnosticItem {
                domain,
                is_primary_host,
                expires_at,
                days_until_expiry,
                status,
                recent_order_failures: failure.map_or(0.0, |f| f.failures),
                last_order_error: failure.map(|f| f.error.clone()),
                last_order_cause: failure.and_then(|f| f.cause.clone()),
                last_order_failed_at: failure.map(|f| f.failed_at),
            }
        })
        .collect();

    items.sort_by(|a, b| {
        a.expires_at
            .cmp(&b.expires_at)
            .then_with(|| a.domain.cmp(&b.domain))
    });

    let expired: Vec<Value> = items
        .iter()
        .filter(|i| i.status == "expired")
        .map(TlsDiagnosticItem::to_json)
        .collect();
    let expiring_soon: Vec<Value> = items
        .iter()
        .filter(|i| i.status == "expiring_soon")
        .map(TlsDiagnosticItem::to_json)
        .collect();
    let repeated_failures: Vec<Value> = items
        .iter()
        .filter(|i| i.recent_order_failures >= TLS_REPEATED_FAILURE_THRESHOLD as f64)
        .map(TlsDiagnosticItem::to_json)
        .collect();
    let healthy_count = items
        .len()
        .saturating_sub(expired.len() + expiring_soon.len());
    let primary_host_certificate = items
        .iter()
        .find(|i| i.is_primary_host)
        .map(TlsDiagnosticItem::to_json);

    let primary_host_not_issued = host_without_cert.and_then(|domain| {
        let failure = failures_by_domain.get(&domain)?;
        Some(json!({
            "domain": domain,
            "recentOrderFailures": js_number(failure.failures),
            "lastOrderError": (!failure.error.is_empty()).then(|| scrub_secrets_from_message(&failure.error)),
            "lastOrderCause": failure.cause,
            "lastOrderFailedAt": iso(failure.failed_at),
        }))
    });

    json!({
        "checkedAt": iso(now),
        "warningThresholdDays": TLS_EXPIRY_WARNING_DAYS,
        "repeatedFailureThreshold": TLS_REPEATED_FAILURE_THRESHOLD,
        "totalCertificates": items.len(),
        "healthyCount": healthy_count,
        "expiringSoonCount": expiring_soon.len(),
        "expiredCount": expired.len(),
        "repeatedFailureCount": repeated_failures.len(),
        "primaryHostDomain": primary_host_domain,
        "primaryHostCertificate": primary_host_certificate,
        "primaryHostNotIssued": primary_host_not_issued,
        "expired": expired,
        "expiringSoon": expiring_soon,
        "repeatedFailures": repeated_failures,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_of(pairs: &[(&str, Value)]) -> ChRow {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn disk_tier_space_bytes_and_ch_row_projection_cover_all_variants() {
        assert_eq!(classify_disk_tier("cache_disk", "cache"), "cache");
        assert_eq!(classify_disk_tier("local_cache", "local"), "cache");
        assert_eq!(classify_disk_tier("s3_cold", "s3"), "cold");
        assert_eq!(classify_disk_tier("az", "azure_blob_storage"), "cold");
        assert_eq!(classify_disk_tier("gcs_bucket", "gcs"), "cold");
        assert_eq!(classify_disk_tier("obj", "object_storage"), "cold");
        assert_eq!(classify_disk_tier("default", "local"), "hot");

        assert_eq!(space_bytes(Some(&json!(-1)), "hot"), None);
        assert_eq!(space_bytes(Some(&json!(0)), "cold"), None);
        assert_eq!(
            space_bytes(Some(&json!(REMOTE_UNBOUNDED_SPACE_THRESHOLD + 1.0)), "cold"),
            None
        );
        assert_eq!(space_bytes(Some(&json!(4096)), "hot"), Some(4096.0));
        assert_eq!(space_bytes(Some(&json!(4096)), "cold"), Some(4096.0));

        let rows = vec![row_of(&[
            ("entry", json!("query-0001")),
            ("host", json!("ch-1")),
            ("status", json!("Failed")),
            ("exception_code", json!(202)),
            (
                "exception_text",
                json!("password=supersecret failed to run DDL"),
            ),
            ("query_duration_ms", json!(123)),
            ("last_exception_time", json!("2026-01-01 00:00:00")),
        ])];
        let projected = project_ch_rows(&rows, DDL_ITEM_FIELDS);
        assert_eq!(projected[0]["entry"], "query-0001");
        assert_eq!(projected[0]["exceptionCode"], 202);
        let msg = projected[0]["exceptionText"].as_str().unwrap_or("");
        assert!(!msg.contains("supersecret"));
        let empty_msg = project_ch_row(&row_of(&[("exception_text", json!(""))]), DDL_ITEM_FIELDS);
        assert!(empty_msg["exceptionText"].is_null());

        let insert_proj = project_ch_rows(&rows, INSERT_TABLE_FIELDS);
        assert!(insert_proj[0]["lastExceptionTime"].is_string());
    }

    #[test]
    fn build_tiered_storage_summary_covers_hot_cold_cache_policies_and_warnings() {
        let disks = vec![
            row_of(&[
                ("host", json!("ch-1:9000")),
                ("name", json!("default")),
                ("type", json!("local")),
                ("path", json!("/var/lib/clickhouse/")),
                ("free_space", json!(100_000_000_u64)),
                ("total_space", json!(1_000_000_000_u64)),
                ("keep_free_space", json!(10_000_000_u64)),
            ]),
            row_of(&[
                ("host", json!("ch-1:9000")),
                ("name", json!("s3_cold")),
                ("type", json!("s3")),
                ("path", json!("s3://bucket/prefix")),
                ("cache_path", json!("/var/cache/s3")),
                ("free_space", json!(0_u64)),
                ("total_space", json!(0_u64)),
            ]),
            row_of(&[
                ("host", json!("ch-1:9000")),
                ("name", json!("s3_cache")),
                ("type", json!("cache")),
                ("path", json!("/var/cache/ch")),
                ("free_space", json!(400_u64)),
                ("total_space", json!(1000_u64)),
            ]),
            row_of(&[("host", json!("ch-1")), ("name", json!(""))]), // skipped empty name
        ];
        let policies = vec![
            row_of(&[
                ("policy_name", json!("tiered")),
                ("volume_name", json!("hot")),
                ("volume_priority", json!(1)),
                ("disks", json!(["default"])),
                ("move_factor", json!(0.2)),
            ]),
            row_of(&[
                ("policy_name", json!("tiered")),
                ("volume_name", json!("hot")), // duplicate skipped
                ("disks", json!(["default"])),
            ]),
            row_of(&[
                ("policy_name", json!("tiered")),
                ("volume_name", json!("cold")),
                ("volume_priority", json!(2)),
                ("disks", json!("s3_cold, missing_cold_disk")),
                ("move_factor", json!(0.0)),
            ]),
            row_of(&[("policy_name", json!(""))]), // skipped empty policy
        ];
        let per_node_parts = vec![
            row_of(&[
                ("host", json!("ch-1:9000")),
                ("disk_name", json!("default")),
                ("bytes_on_disk", json!(500_000_u64)),
                ("parts", json!(12)),
            ]),
            row_of(&[
                ("host", json!("ch-1:9000")),
                ("disk_name", json!("s3_cold")),
                ("bytes_on_disk", json!(9_000_000_u64)),
                ("parts", json!(30)),
            ]),
            row_of(&[("host", json!("ch-1")), ("disk_name", json!(""))]), // skipped
        ];

        // 1. Without cluster part rows -> sums from per-node disks
        let summary_local = build_tiered_storage_summary(&disks, &policies, &per_node_parts, &[]);
        assert_eq!(summary_local["hasObjectStorage"], true);
        assert_eq!(summary_local["hotBytesInBytes"], 500_000);
        assert_eq!(summary_local["coldBytesInBytes"], 9_000_000);
        assert_eq!(summary_local["cacheUsedInBytes"], 600);
        assert_eq!(summary_local["cacheTotalInBytes"], 1000);
        let warnings = summary_local["warnings"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let codes: Vec<&str> = warnings.iter().filter_map(|w| w["code"].as_str()).collect();
        assert!(codes.contains(&"cold-disk-unavailable"), "{codes:?}");
        assert!(codes.contains(&"hot-disk-near-move-threshold"), "{codes:?}");

        // 2. With cluster part rows -> sums from cluster part rows instead of local fallback
        let cluster_parts = vec![
            row_of(&[
                ("disk_name", json!("default")),
                ("bytes_on_disk", json!(700)),
            ]),
            row_of(&[
                ("disk_name", json!("s3_cold")),
                ("bytes_on_disk", json!(300)),
            ]),
            row_of(&[
                ("disk_name", json!("s3_cache")),
                ("bytes_on_disk", json!(50)),
            ]),
        ];
        let summary_cluster =
            build_tiered_storage_summary(&disks, &policies, &per_node_parts, &cluster_parts);
        assert_eq!(summary_cluster["hotBytesInBytes"], 700);
        assert_eq!(summary_cluster["coldBytesInBytes"], 300);
    }
}
