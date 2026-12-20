//! Core OneUptime Health routes served by `ou-admin` (#14023), matching
//! `packages/App/API/AdminHealth.ts` for every edition (Community & Enterprise):
//!
//! Cluster-key authenticated (`require_cluster_key`):
//! - `POST /api/admin/health/support-bundle`
//! - `POST /api/admin/health/backup-run`
//! - `POST /api/admin/health/host-checks`
//! - `POST /api/admin/health/address-check`
//!
//! Master admin session OR Master API key (`require_master_admin_or_api_key`):
//! - `GET /api/admin/health/support-bundle`
//! - `GET /api/admin/health/clickhouse-capacity`
//! - `GET /api/admin/health/instance-health-logs`
//! - `GET /api/admin/health/logs`
//! - `GET /api/admin/health/migrations`
//! - `GET /api/admin/health/findings-history`
//!
//! Master admin session only (`require_master_admin_session`):
//! - `GET /api/admin/health/capacity`
//! - `GET /api/admin/health/capacity/plan`
//! - `GET /api/admin/health/fleet`
//! - `GET /api/admin/health/probe-replicas`
//! - `GET /api/admin/health/versions`
//! - `GET /api/admin/health/running-processes`
//! - `GET /api/admin/health/processes`
//! - `GET /api/admin/health/job-failures`
//! - `GET /api/admin/health/queue-failures`
//! - `POST /api/admin/health/queues/{queue_name}/failed-jobs/retry`
//! - `POST /api/admin/health/queues/{queue_name}/failed-jobs/discard`
//! - `GET /api/admin/health/delivery`
//! - `GET /api/admin/health/receiving`
//! - `GET /api/admin/health/network` & `POST /api/admin/health/network`
//! - `GET /api/admin/health/clickhouse-mutations`
//! - `GET /api/admin/health/postgres-lock-waits`
//! - `GET /api/admin/health/scheduled-jobs`
//! - `GET /api/admin/health/visitor-addresses`
//! - `POST /api/admin/health/actions/{kind}`

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use chrono::{DateTime, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_wire::ExceptionCode;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::answers::{exception_answer, request_id};
use crate::delivery_ledger;
use crate::master_admin_auth::MasterAdminPrincipal;
use crate::receiving_history;
use crate::scheduled_jobs::{scheduled_jobs_answer, ScheduledJobsUnread};
use crate::AdminState;

const ALLOWED_HOST_CHECKS_INTERVALS: &[i64] = &[5, 10, 15, 30, 60, 120, 360, 720, 1440];
const ALLOWED_HOST_CHECK_TOOLS: &[&str] = &["npm-run-doctor", "diagnose-sh", "quickstart-doctor"];

fn json_ok(value: Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let body = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
    (StatusCode::OK, headers, body).into_response()
}

fn bad_data(headers: &HeaderMap, message: &str) -> Response {
    let req_id = request_id(headers);
    exception_answer(ExceptionCode::BadDataException, message, &req_id)
}

fn server_error(headers: &HeaderMap, message: &str) -> Response {
    let req_id = request_id(headers);
    exception_answer(ExceptionCode::GeneralException, message, &req_id)
}

fn install_kind_from_state(state: &AdminState) -> &'static str {
    // How the app says this server was installed, as OneUptime Health's answer names it.
    let install_kind = state.health_settings().install_kind;
    if install_kind != ou_config::setup::InstallKind::Unknown {
        return crate::health_catalogue::install_kind_name(install_kind);
    }
    "docker-compose"
}

fn parse_u64_json(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        .unwrap_or(0)
}

async fn pg_table_exists(pool: &PgPool, table_name: &str) -> bool {
    sqlx::query_scalar::<_, bool>(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM information_schema.tables
            WHERE table_schema = 'public' AND table_name = $1
        )
        "#,
    )
    .bind(table_name)
    .fetch_one(pool)
    .await
    .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// 1. ClickHouse Capacity (`GET /api/admin/health/clickhouse-capacity`)
// ---------------------------------------------------------------------------

async fn collect_clickhouse_capacity(state: &AdminState) -> Value {
    let now = Utc::now().to_rfc3339();
    let Some(ch) = state.clickhouse_client() else {
        return json!({
            "checked": false,
            "checkedAt": now,
            "configured": false,
            "reachable": false,
            "disks": [],
            "tables": [],
            "totalBytes": 0,
            "freeBytes": 0,
            "usedBytes": 0,
            "usedPercent": 0.0,
            "error": Value::Null,
        });
    };

    if let Err(err) = ch.ping().await {
        return json!({
            "checked": false,
            "checkedAt": now,
            "configured": true,
            "reachable": false,
            "disks": [],
            "tables": [],
            "totalBytes": 0,
            "freeBytes": 0,
            "usedBytes": 0,
            "usedPercent": 0.0,
            "error": err.to_string(),
        });
    }

    #[derive(Deserialize)]
    struct DiskRow {
        name: String,
        #[serde(default)]
        free_space: Value,
        #[serde(default)]
        total_space: Value,
    }

    #[derive(Deserialize)]
    struct TableRow {
        database: String,
        table: String,
        #[serde(default)]
        bytes_on_disk: Value,
        #[serde(default)]
        rows: Value,
        #[serde(default)]
        parts: Value,
    }

    let mut total_bytes: u64 = 0;
    let mut free_bytes: u64 = 0;
    let mut disks_json = Vec::new();

    if let Ok(rows) = ch
        .query_json_rows::<DiskRow>("SELECT name, free_space, total_space FROM system.disks")
        .await
    {
        for row in rows {
            let free = parse_u64_json(&row.free_space);
            let total = parse_u64_json(&row.total_space);
            let used = total.saturating_sub(free);
            let used_percent = if total > 0 {
                ((used as f64) / (total as f64)) * 100.0
            } else {
                0.0
            };
            total_bytes = total_bytes.saturating_add(total);
            free_bytes = free_bytes.saturating_add(free);
            disks_json.push(json!({
                "name": row.name,
                "freeBytes": free,
                "totalBytes": total,
                "usedBytes": used,
                "usedPercent": (used_percent * 100.0).round() / 100.0,
            }));
        }
    }

    let mut tables_json = Vec::new();
    if let Ok(rows) = ch
        .query_json_rows::<TableRow>(
            "SELECT database, table, sum(bytes_on_disk) AS bytes_on_disk, sum(rows) AS rows, count() AS parts \
             FROM system.parts WHERE active = 1 GROUP BY database, table ORDER BY bytes_on_disk DESC LIMIT 50",
        )
        .await
    {
        for row in rows {
            tables_json.push(json!({
                "database": row.database,
                "table": row.table,
                "bytesOnDisk": parse_u64_json(&row.bytes_on_disk),
                "rows": parse_u64_json(&row.rows),
                "parts": parse_u64_json(&row.parts),
            }));
        }
    }

    let used_bytes = total_bytes.saturating_sub(free_bytes);
    let used_percent = if total_bytes > 0 {
        ((used_bytes as f64) / (total_bytes as f64)) * 100.0
    } else {
        0.0
    };

    json!({
        "checked": true,
        "checkedAt": now,
        "configured": true,
        "reachable": true,
        "disks": disks_json,
        "tables": tables_json,
        "totalBytes": total_bytes,
        "freeBytes": free_bytes,
        "usedBytes": used_bytes,
        "usedPercent": (used_percent * 100.0).round() / 100.0,
        "error": Value::Null,
    })
}

pub(crate) async fn handle_get_clickhouse_capacity(State(state): State<AdminState>) -> Response {
    json_ok(collect_clickhouse_capacity(&state).await)
}

// ---------------------------------------------------------------------------
// 2. ClickHouse Mutations (`GET /api/admin/health/clickhouse-mutations`)
//    SECURITY: NEVER selects `command` from `system.mutations` (may contain row values).
// ---------------------------------------------------------------------------

async fn collect_clickhouse_mutations(state: &AdminState) -> Value {
    let Some(ch) = state.clickhouse_client() else {
        return json!({
            "checked": false,
            "unfinished": Value::Null,
            "failed": Value::Null,
            "mutations": [],
            "activeMerges": Value::Null,
            "settings": [],
        });
    };

    if ch.ping().await.is_err() {
        return json!({
            "checked": false,
            "unfinished": Value::Null,
            "failed": Value::Null,
            "mutations": [],
            "activeMerges": Value::Null,
            "settings": [],
        });
    }

    #[derive(Deserialize)]
    struct MutationRow {
        database: String,
        table: String,
        mutation_id: String,
        #[serde(default)]
        parts_to_do: Value,
        #[serde(default)]
        create_time: Option<String>,
        #[serde(default)]
        latest_fail_time: Option<String>,
        #[serde(default)]
        latest_fail_reason: Option<String>,
    }

    #[derive(Deserialize)]
    struct CountRow {
        #[serde(default)]
        cnt: Value,
    }

    #[derive(Deserialize)]
    struct SettingRow {
        name: String,
        value: String,
    }

    let mut mutations_json = Vec::new();
    let mut failed_count: u64 = 0;

    // Deliberately excludes `command` (may hold customer row literals).
    if let Ok(rows) = ch
        .query_json_rows::<MutationRow>(
            "SELECT database, table, mutation_id, parts_to_do, \
             toString(create_time) AS create_time, \
             toString(latest_fail_time) AS latest_fail_time, \
             latest_fail_reason \
             FROM system.mutations WHERE is_done = 0 ORDER BY create_time ASC LIMIT 100",
        )
        .await
    {
        for row in rows {
            let fail_reason = row.latest_fail_reason.filter(|s| !s.trim().is_empty());
            if fail_reason.is_some() {
                failed_count += 1;
            }
            mutations_json.push(json!({
                "database": row.database,
                "table": row.table,
                "mutationId": row.mutation_id,
                "partsToDo": parse_u64_json(&row.parts_to_do),
                "createdAt": row.create_time,
                "failedAt": row.latest_fail_time.filter(|s| !s.starts_with("1970-01-01")),
                "failReason": fail_reason,
            }));
        }
    }

    let active_merges = ch
        .query_json_rows::<CountRow>("SELECT count() AS cnt FROM system.merges")
        .await
        .ok()
        .and_then(|rows| rows.first().map(|r| parse_u64_json(&r.cnt)))
        .unwrap_or(0);

    let settings_json = ch
        .query_json_rows::<SettingRow>(
            "SELECT name, value FROM system.settings \
             WHERE name IN ('parts_to_delay_insert', 'parts_to_throw_insert', 'max_parts_in_total', 'max_concurrent_queries') \
             ORDER BY name ASC",
        )
        .await
        .map(|rows| {
            rows.into_iter()
                .map(|r| json!({ "name": r.name, "value": r.value }))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    json!({
        "checked": true,
        "unfinished": mutations_json.len(),
        "failed": failed_count,
        "mutations": mutations_json,
        "activeMerges": active_merges,
        "settings": settings_json,
    })
}

pub(crate) async fn handle_get_clickhouse_mutations(State(state): State<AdminState>) -> Response {
    json_ok(collect_clickhouse_mutations(&state).await)
}

// ---------------------------------------------------------------------------
// 3. Migrations (`GET /api/admin/health/migrations`)
// ---------------------------------------------------------------------------

/// What the Migrations page reads, as the Node release answers it
/// (`getMigrationStatus`): see [`crate::migration_status`].
pub(crate) async fn collect_migrations(state: &AdminState) -> Value {
    crate::migration_status::collect_migration_status(state).await
}

pub(crate) async fn handle_get_migrations(State(state): State<AdminState>) -> Response {
    json_ok(collect_migrations(&state).await)
}

// ---------------------------------------------------------------------------
// 4. Instance Health Logs (`GET /api/admin/health/instance-health-logs`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct LimitQuery {
    pub limit: Option<i64>,
    pub level: Option<String>,
}

async fn collect_instance_health_logs(state: &AdminState, limit: i64) -> Value {
    let clamped = limit.clamp(1, 500);
    let Some(pool) = state.postgres_pool() else {
        return json!({ "logs": [] });
    };
    if !pg_table_exists(pool, "InstanceHealthLog").await {
        return json!({ "logs": [] });
    }
    let rows = sqlx::query(
        r#"
        SELECT "_id", "createdAt", "eventType", "status", "message",
               "messageTemplate", "messageValues", "completedAt", "nextCheckAt",
               "capacityBeforePercent"::float8 AS capacity_before,
               "capacityAfterPercent"::float8 AS capacity_after,
               "thresholdPercent", "targetPercent", "estimatedFreedBytes", "metadata"
        FROM "InstanceHealthLog"
        WHERE "deletedAt" IS NULL
        ORDER BY "createdAt" DESC
        LIMIT $1
        "#,
    )
    .bind(clamped)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let logs: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let id: Uuid = row.try_get("_id").unwrap_or_default();
            let created_at: DateTime<Utc> = row.try_get("createdAt").unwrap_or_else(|_| Utc::now());
            let completed_at: Option<DateTime<Utc>> = row.try_get("completedAt").ok().flatten();
            let next_check_at: Option<DateTime<Utc>> = row.try_get("nextCheckAt").ok().flatten();
            json!({
                "_id": id.to_string(),
                "id": id.to_string(),
                "createdAt": created_at.to_rfc3339(),
                "eventType": row.try_get::<String, _>("eventType").unwrap_or_default(),
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "message": row.try_get::<String, _>("message").unwrap_or_default(),
                "messageTemplate": row.try_get::<Option<String>, _>("messageTemplate").ok().flatten(),
                "messageValues": row.try_get::<Option<Value>, _>("messageValues").ok().flatten(),
                "completedAt": completed_at.map(|t| t.to_rfc3339()),
                "nextCheckAt": next_check_at.map(|t| t.to_rfc3339()),
                "capacityBeforePercent": row.try_get::<Option<f64>, _>("capacity_before").ok().flatten(),
                "capacityAfterPercent": row.try_get::<Option<f64>, _>("capacity_after").ok().flatten(),
                "thresholdPercent": row.try_get::<Option<i32>, _>("thresholdPercent").ok().flatten(),
                "targetPercent": row.try_get::<Option<i32>, _>("targetPercent").ok().flatten(),
                "estimatedFreedBytes": row.try_get::<Option<i64>, _>("estimatedFreedBytes").ok().flatten(),
                "metadata": row.try_get::<Option<Value>, _>("metadata").ok().flatten(),
            })
        })
        .collect();

    json!({ "logs": logs })
}

pub(crate) async fn handle_get_instance_health_logs(
    State(state): State<AdminState>,
    Query(query): Query<LimitQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(100);
    json_ok(collect_instance_health_logs(&state, limit).await)
}

// ---------------------------------------------------------------------------
// 5. Diagnostic Logs (`GET /api/admin/health/logs`)
// ---------------------------------------------------------------------------

pub(crate) async fn handle_get_logs(
    State(state): State<AdminState>,
    Query(query): Query<LimitQuery>,
) -> Response {
    let level = query
        .level
        .unwrap_or_else(|| state.log_level().current_level_name().to_string());
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let health_logs = collect_instance_health_logs(&state, limit).await;
    json_ok(json!({
        "checkedAt": Utc::now().to_rfc3339(),
        "level": level,
        "logs": health_logs["logs"],
    }))
}

// ---------------------------------------------------------------------------
// 6. Findings History (`GET /api/admin/health/findings-history`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct DaysQuery {
    pub days: Option<i64>,
}

/// `?days=` (1 to 90, 30 by default) and `?timezone=` (an IANA zone, UTC
/// otherwise), read as Node reads them: as they are given.
#[derive(Debug, Deserialize)]
pub(crate) struct FindingsHistoryQuery {
    pub days: Option<String>,
    pub timezone: Option<String>,
}

/// The record of what needed attention, in Node's shape
/// (`readInstallationHealthHistory`).
pub(crate) async fn read_findings_history(
    state: &AdminState,
    days: i64,
    timezone: (String, ou_tz::Tz),
    with_actor_names: bool,
) -> Result<crate::health_history::HistoryAnswer, String> {
    let pool = state
        .postgres_pool()
        .ok_or_else(|| "PostgreSQL is not set up on this server".to_string())?;
    crate::health_history::read_history(pool, days, timezone, Utc::now(), with_actor_names)
        .await
        .map_err(|err| err.to_string())
}

/// What needed attention, and when (#12786): the record the Workers keep
/// every 5 minutes (`InstanceHealth:RecordFindings`) - each finding's
/// periods, each day's score, the stretches no check ran, and whether the
/// Workers still record - with what changed on the server in that time.
pub(crate) async fn handle_get_findings_history(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Query(query): Query<FindingsHistoryQuery>,
) -> Response {
    let days = crate::health_history::history_days(query.days.as_deref());
    let timezone = crate::health_history::history_timezone(query.timezone.as_deref());
    match read_findings_history(&state, days, timezone, true).await {
        Ok(answer) => match serde_json::to_value(&answer) {
            Ok(value) => json_ok(value),
            Err(err) => server_error(&headers, &err.to_string()),
        },
        Err(err) => server_error(&headers, &err),
    }
}

// ---------------------------------------------------------------------------
// 7. Fleet (`GET /api/admin/health/fleet`) & Probe Replicas (`GET /api/admin/health/probe-replicas`)
// ---------------------------------------------------------------------------

async fn collect_fleet(state: &AdminState) -> Value {
    let now = Utc::now().to_rfc3339();
    let install_kind = install_kind_from_state(state);
    let server_version = state.app_version().to_string();

    let Some(pool) = state.postgres_pool() else {
        return json!({
            "checkedAt": now,
            "installKind": install_kind,
            "serverVersion": server_version,
            "globalProbes": Value::Null,
            "globalRunners": Value::Null,
        });
    };

    let global_probes = if pg_table_exists(pool, "Probe").await {
        let rows = sqlx::query(
            r#"
            SELECT "_id", "name", "lastAlive", "reportedVersion", "probeVersion",
                   "connectionStatus", "checksLateSince", "checksLastLateAt",
                   "checksLastLateDueAt", "devicePollsLateSince", "devicePollsLastLateAt"
            FROM "Probe"
            WHERE "deletedAt" IS NULL AND "isGlobalProbe" = true
            ORDER BY "name" ASC
            "#,
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let list: Vec<Value> = rows
            .into_iter()
            .map(|row| {
                let id: Uuid = row.try_get("_id").unwrap_or_default();
                let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
                let reported_ver: Option<String> = row.try_get("reportedVersion").ok().flatten();
                let probe_ver: Option<String> = row.try_get("probeVersion").ok().flatten();
                let conn_status: Option<String> = row.try_get("connectionStatus").ok().flatten();
                let is_connected = conn_status
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("connected"))
                    || last_alive.is_some_and(|t| Utc::now().signed_duration_since(t).num_seconds() <= 300);
                json!({
                    "id": id.to_string(),
                    "name": row.try_get::<String, _>("name").unwrap_or_default(),
                    "lastAlive": last_alive.map(|t| t.to_rfc3339()),
                    "checksLateSince": row.try_get::<Option<DateTime<Utc>>, _>("checksLateSince").ok().flatten().map(|t| t.to_rfc3339()),
                    "checksLastLateAt": row.try_get::<Option<DateTime<Utc>>, _>("checksLastLateAt").ok().flatten().map(|t| t.to_rfc3339()),
                    "checksLastLateDueAt": row.try_get::<Option<DateTime<Utc>>, _>("checksLastLateDueAt").ok().flatten().map(|t| t.to_rfc3339()),
                    "devicePollsLateSince": row.try_get::<Option<DateTime<Utc>>, _>("devicePollsLateSince").ok().flatten().map(|t| t.to_rfc3339()),
                    "devicePollsLastLateAt": row.try_get::<Option<DateTime<Utc>>, _>("devicePollsLastLateAt").ok().flatten().map(|t| t.to_rfc3339()),
                    "devicePollsLastLateDueAt": Value::Null,
                    "version": reported_ver.or(probe_ver),
                    "replicaCount": if is_connected { 1 } else { 0 },
                    "unhealthyReplicaCount": 0,
                    "load": Value::Null,
                    "autoscaler": Value::Null,
                    "maxReplicas": Value::Null,
                })
            })
            .collect();
        Value::Array(list)
    } else {
        Value::Array(Vec::new())
    };

    let global_runners = if pg_table_exists(pool, "Runner").await {
        let rows = sqlx::query(
            r#"
            SELECT "_id", "name", "lastAlive", "agentVersion"
            FROM "Runner"
            WHERE "deletedAt" IS NULL AND "isGlobalRunner" = true
            ORDER BY "name" ASC
            "#,
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let list: Vec<Value> = rows
            .into_iter()
            .map(|row| {
                let id: Uuid = row.try_get("_id").unwrap_or_default();
                let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
                json!({
                    "id": id.to_string(),
                    "name": row.try_get::<String, _>("name").unwrap_or_default(),
                    "lastAlive": last_alive.map(|t| t.to_rfc3339()),
                    "version": row.try_get::<Option<String>, _>("agentVersion").ok().flatten(),
                })
            })
            .collect();
        Value::Array(list)
    } else {
        Value::Array(Vec::new())
    };

    json!({
        "checkedAt": now,
        "installKind": install_kind,
        "serverVersion": server_version,
        "globalProbes": global_probes,
        "globalRunners": global_runners,
    })
}

pub(crate) async fn handle_get_fleet(State(state): State<AdminState>) -> Response {
    json_ok(collect_fleet(&state).await)
}

pub(crate) async fn handle_get_probe_replicas(State(state): State<AdminState>) -> Response {
    let Some(pool) = state.postgres_pool() else {
        return json_ok(json!({ "checked": false, "probes": [] }));
    };
    if !pg_table_exists(pool, "Probe").await {
        return json_ok(json!({ "checked": true, "probes": [] }));
    }
    let rows = sqlx::query(
        r#"
        SELECT "_id", "name", "lastAlive", "reportedVersion", "probeVersion"
        FROM "Probe"
        WHERE "deletedAt" IS NULL AND "isGlobalProbe" = true
        ORDER BY "name" ASC
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let probes: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let id: Uuid = row.try_get("_id").unwrap_or_default();
            let name: String = row.try_get("name").unwrap_or_default();
            let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
            let version: Option<String> = row
                .try_get::<Option<String>, _>("reportedVersion")
                .ok()
                .flatten()
                .or_else(|| {
                    row.try_get::<Option<String>, _>("probeVersion")
                        .ok()
                        .flatten()
                });
            let mut replicas = Vec::new();
            if let Some(ts) = last_alive {
                if Utc::now().signed_duration_since(ts).num_seconds() <= 300 {
                    replicas.push(json!({
                        "instanceId": id.to_string(),
                        "hostname": name,
                        "version": version,
                        "reportedAt": ts.to_rfc3339(),
                        "issues": [],
                    }));
                }
            }
            json!({
                "probeId": id.to_string(),
                "probeName": name,
                "replicas": replicas,
            })
        })
        .collect();

    json_ok(json!({
        "checked": true,
        "probes": probes,
    }))
}

// ---------------------------------------------------------------------------
// 8. Versions (`GET /api/admin/health/versions`) & Processes (`running-processes`, `processes`)
// ---------------------------------------------------------------------------

pub(crate) async fn collect_versions(state: &AdminState) -> Value {
    let now = Utc::now().to_rfc3339();
    let app_version = state.app_version().to_string();
    let install_kind = install_kind_from_state(state);

    let mut datastores = Vec::new();
    if let Some(pool) = state.postgres_pool() {
        let pg_ver: Option<String> = sqlx::query_scalar("SHOW server_version")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        datastores.push(json!({ "name": "PostgreSQL", "version": pg_ver }));
    }
    if let Some(ch) = state.clickhouse_client() {
        #[derive(Deserialize)]
        struct VerRow {
            v: String,
        }
        let ch_ver = ch
            .query_json_rows::<VerRow>("SELECT version() AS v")
            .await
            .ok()
            .and_then(|rows| rows.into_iter().next().map(|r| r.v));
        datastores.push(json!({ "name": "ClickHouse", "version": ch_ver }));
    }
    if state.cache_backend().is_some() {
        datastores.push(json!({ "name": "Valkey", "version": Value::Null }));
    }

    let fleet = collect_fleet(state).await;
    let global_probes = fleet["globalProbes"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|p| {
                    json!({
                        "id": p["id"],
                        "name": p["name"],
                        "version": p["version"],
                        "isConnected": p["replicaCount"].as_u64().unwrap_or(0) > 0,
                        "replicas": [],
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let global_runners = fleet["globalRunners"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|r| {
                    let is_connected = r["lastAlive"].as_str().is_some();
                    json!({
                        "id": r["id"],
                        "name": r["name"],
                        "version": r["version"],
                        "isConnected": is_connected,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    // Every server process and the release it runs, from the process
    // registry, as the Node release read them: null while Valkey cannot be read.
    let processes = read_process_fleet(state).await.map(|fleet| {
        fleet
            .running
            .iter()
            .map(|process| {
                json!({
                    "role": process.view.role,
                    "hostname": process.view.hostname,
                    "version": process.view.version,
                    "build": process.view.build,
                    "startedAt": process.view.started_at,
                })
            })
            .collect::<Vec<_>>()
    });

    json!({
        "checkedAt": now,
        "installKind": install_kind,
        "server": {
            "version": app_version,
            "runtime": "rust",
        },
        "processes": processes,
        "globalProbes": global_probes,
        "globalRunners": global_runners,
        "datastores": datastores,
    })
}

pub(crate) async fn handle_get_versions(State(state): State<AdminState>) -> Response {
    json_ok(collect_versions(&state).await)
}

/// Every OneUptime process that says it runs, as the Node release answers
/// it (`getFleetProcesses`): see [`crate::fleet_processes`].
pub(crate) async fn collect_running_processes(state: &AdminState) -> Value {
    crate::fleet_processes::collect_running_processes(state).await
}

pub(crate) async fn handle_get_running_processes(State(state): State<AdminState>) -> Response {
    json_ok(collect_running_processes(&state).await)
}

/// Every server process, with its release, its memory and its restarts,
/// and the boots that ended in the last day with how each ended, as the
/// Node release answered `GET /api/admin/health/processes`
/// ([`crate::process_registry`]): `{ processes }`, `null` while Valkey cannot
/// be read, as each process reports to it. The settings' fingerprints are
/// compared on the server, and never sent.
pub(crate) async fn collect_processes(state: &AdminState) -> Value {
    read_process_fleet(state)
        .await
        .and_then(|fleet| {
            serde_json::to_value(crate::process_health::without_fingerprints(fleet)).ok()
        })
        .unwrap_or(Value::Null)
}

/// Every server process as Valkey holds them, this process's own view taken
/// live (`ProcessRegistry.read`); `None` while Valkey cannot be read.
pub(crate) async fn read_process_fleet(
    state: &AdminState,
) -> Option<crate::process_health::ProcessFleet> {
    let valkey = state.cache_backend()?.as_valkey()?;
    let now = Utc::now();
    let own = crate::process_registry::running().map(|registry| registry.own_view(now));
    crate::process_registry::read_fleet(
        valkey,
        state.process_registry_keys(),
        own,
        now,
        crate::health_catalogue::install_kind_name(state.health_settings().install_kind),
    )
    .await
    .map_err(|err| tracing::debug!("Could not read the server's processes: {err}"))
    .ok()
}

pub(crate) async fn handle_get_processes(State(state): State<AdminState>) -> Response {
    json_ok(json!({ "processes": collect_processes(&state).await }))
}

// ---------------------------------------------------------------------------
// 9. Capacity (`GET /api/admin/health/capacity`) & Capacity Plan (`GET /api/admin/health/capacity/plan`)
// ---------------------------------------------------------------------------

/// What this server is about to run out of (`getInstanceCapacityAnswer`,
/// #14868): each limit judged now, in the keys the Capacity page parses,
/// with its last 30 days and when it runs out.
pub(crate) async fn handle_get_capacity(State(state): State<AdminState>) -> Response {
    let answer = crate::instance_capacity_read::read_capacity_answer(&state).await;
    json_ok(
        serde_json::to_value(answer).unwrap_or_else(|_| json!({ "results": [], "checkedAt": "" })),
    )
}

/// The capacity plan (`getCapacityPlan`, #14868): which scale profile fits
/// what this server measures, each resource's fit and the changes to make,
/// in the keys the Capacity plan page parses.
pub(crate) async fn handle_get_capacity_plan(State(state): State<AdminState>) -> Response {
    let plan = crate::capacity_plan::read_capacity_plan(
        &crate::instance_capacity_read::CapacitySources::of(&state),
        &state.health_settings().plan_install,
    )
    .await;
    json_ok(serde_json::to_value(plan).unwrap_or_else(|_| json!({})))
}

// ---------------------------------------------------------------------------
// 10. Job Failures & Queue Failures & Retry / Discard
// ---------------------------------------------------------------------------

async fn collect_job_failures(state: &AdminState) -> Value {
    let now = Utc::now().to_rfc3339();
    let Some(pool) = state.postgres_pool() else {
        return json!({
            "isChecked": false,
            "checkedAt": now,
            "jobs": [],
        });
    };

    if !pg_table_exists(pool, "ou_job_dead_letters").await {
        return json!({
            "isChecked": true,
            "checkedAt": now,
            "jobs": [],
        });
    }

    let rows = sqlx::query(
        r#"
        SELECT "queue",
               COALESCE("payload"->>'jobName', "payload"->>'type', "queue") AS job_name,
               COALESCE("last_error", 'Unknown error') AS reason,
               COUNT(*) AS last_hour,
               COUNT(*) FILTER (WHERE "failed_at" >= NOW() - INTERVAL '15 minutes') AS last_fifteen,
               MIN("failed_at") AS first_at,
               MAX("failed_at") AS last_at
        FROM "ou_job_dead_letters"
        WHERE "failed_at" >= NOW() - INTERVAL '1 hour'
        GROUP BY "queue", job_name, reason
        ORDER BY last_hour DESC
        LIMIT 100
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let jobs: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let first_at: DateTime<Utc> = row.try_get("first_at").unwrap_or_else(|_| Utc::now());
            let last_at: DateTime<Utc> = row.try_get("last_at").unwrap_or_else(|_| Utc::now());
            json!({
                "queue": row.try_get::<String, _>("queue").unwrap_or_default(),
                "job": row.try_get::<String, _>("job_name").unwrap_or_default(),
                "lastHour": row.try_get::<i64, _>("last_hour").unwrap_or(0),
                "lastFifteenMinutes": row.try_get::<i64, _>("last_fifteen").unwrap_or(0),
                "firstAt": first_at.to_rfc3339(),
                "lastAt": last_at.to_rfc3339(),
                "reason": row.try_get::<String, _>("reason").unwrap_or_default(),
            })
        })
        .collect();

    json!({
        "isChecked": true,
        "checkedAt": now,
        "jobs": jobs,
    })
}

pub(crate) async fn handle_get_job_failures(State(state): State<AdminState>) -> Response {
    json_ok(collect_job_failures(&state).await)
}

async fn collect_queue_failures(state: &AdminState) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return json!({
            "checked": false,
            "queues": [],
            "unreadQueues": [],
        });
    };

    if !pg_table_exists(pool, "ou_job_dead_letters").await {
        return json!({
            "checked": true,
            "queues": [],
            "unreadQueues": [],
        });
    }

    let waiting_by_queue: HashMap<String, i64> = if pg_table_exists(pool, "ou_jobs").await {
        sqlx::query(
            r#"SELECT "queue", COUNT(*) AS cnt FROM "ou_jobs" WHERE "status" = 'queued' GROUP BY "queue""#,
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            (
                row.try_get::<String, _>("queue").unwrap_or_default(),
                row.try_get::<i64, _>("cnt").unwrap_or(0),
            )
        })
        .collect()
    } else {
        HashMap::new()
    };

    let rows = sqlx::query(
        r#"
        SELECT "queue",
               "last_error",
               COUNT(*) AS cnt,
               MAX("failed_at") AS last_failed_at
        FROM "ou_job_dead_letters"
        GROUP BY "queue", "last_error"
        ORDER BY "queue" ASC, cnt DESC
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut by_queue: BTreeMap<String, (i64, Vec<Value>)> = BTreeMap::new();
    for row in rows {
        let queue: String = row.try_get("queue").unwrap_or_default();
        let reason: Option<String> = row.try_get("last_error").ok().flatten();
        let cnt: i64 = row.try_get("cnt").unwrap_or(0);
        let last_failed_at: Option<DateTime<Utc>> = row.try_get("last_failed_at").ok().flatten();
        let entry = by_queue.entry(queue).or_insert_with(|| (0, Vec::new()));
        entry.0 += cnt;
        entry.1.push(json!({
            "reason": reason,
            "count": cnt,
            "lastFailedAt": last_failed_at.map(|t| t.to_rfc3339()),
        }));
    }

    let queues: Vec<Value> = by_queue
        .into_iter()
        .map(|(queue_name, (failed, reasons))| {
            let waiting = waiting_by_queue.get(&queue_name).copied().unwrap_or(0);
            json!({
                "queueName": queue_name,
                "failed": failed,
                "waiting": waiting,
                "reasons": reasons,
            })
        })
        .collect();

    json!({
        "checked": true,
        "queues": queues,
        "unreadQueues": [],
    })
}

pub(crate) async fn handle_get_queue_failures(State(state): State<AdminState>) -> Response {
    json_ok(collect_queue_failures(&state).await)
}

async fn retry_queue_dead_letters(
    pool: &PgPool,
    queue_name: Option<&str>,
) -> Result<u64, sqlx::Error> {
    if !pg_table_exists(pool, "ou_job_dead_letters").await
        || !pg_table_exists(pool, "ou_jobs").await
    {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let rows = match queue_name {
        Some(q) => {
            sqlx::query(
                r#"
                DELETE FROM "ou_job_dead_letters"
                WHERE "queue" = $1
                RETURNING "queue", "payload"
                "#,
            )
            .bind(q)
            .fetch_all(&mut *tx)
            .await?
        }
        None => {
            sqlx::query(
                r#"
                DELETE FROM "ou_job_dead_letters"
                RETURNING "queue", "payload"
                "#,
            )
            .fetch_all(&mut *tx)
            .await?
        }
    };

    let mut requeued: u64 = 0;
    for row in rows {
        let queue: String = row.try_get("queue")?;
        let payload: Value = row.try_get("payload")?;
        sqlx::query(
            r#"
            INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "available_at")
            VALUES ($1, $2, 'queued', 0, NOW())
            "#,
        )
        .bind(queue)
        .bind(payload)
        .execute(&mut *tx)
        .await?;
        requeued += 1;
    }
    tx.commit().await?;
    Ok(requeued)
}

async fn discard_queue_dead_letters(pool: &PgPool, queue_name: &str) -> Result<u64, sqlx::Error> {
    if !pg_table_exists(pool, "ou_job_dead_letters").await {
        return Ok(0);
    }
    let res = sqlx::query(r#"DELETE FROM "ou_job_dead_letters" WHERE "queue" = $1"#)
        .bind(queue_name)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

pub(crate) async fn handle_post_queue_failed_jobs_retry(
    State(state): State<AdminState>,
    Path(queue_name): Path<String>,
    headers: HeaderMap,
) -> Response {
    if queue_name.trim().is_empty() {
        return bad_data(&headers, "Queue name is required.");
    }
    let affected = match state.postgres_pool() {
        Some(pool) => match retry_queue_dead_letters(pool, Some(&queue_name)).await {
            Ok(n) => n,
            Err(err) => {
                tracing::error!(error = %err, queue = %queue_name, "failed to retry dead-letter jobs");
                return server_error(&headers, "Failed to re-queue failed jobs.");
            }
        },
        None => 0,
    };
    json_ok(json!({
        "queueName": queue_name,
        "action": "retry",
        "affected": affected,
    }))
}

pub(crate) async fn handle_post_queue_failed_jobs_discard(
    State(state): State<AdminState>,
    Path(queue_name): Path<String>,
    headers: HeaderMap,
) -> Response {
    if queue_name.trim().is_empty() {
        return bad_data(&headers, "Queue name is required.");
    }
    let affected = match state.postgres_pool() {
        Some(pool) => match discard_queue_dead_letters(pool, &queue_name).await {
            Ok(n) => n,
            Err(err) => {
                tracing::error!(error = %err, queue = %queue_name, "failed to discard dead-letter jobs");
                return server_error(&headers, "Failed to discard failed jobs.");
            }
        },
        None => 0,
    };
    json_ok(json!({
        "queueName": queue_name,
        "action": "discard",
        "affected": affected,
    }))
}

// ---------------------------------------------------------------------------
// 11. Delivery (`GET /api/admin/health/delivery`) & Receiving (`GET /api/admin/health/receiving`)
// ---------------------------------------------------------------------------

/// How every project's notifications went in the last hour and the last 24
/// hours (`getDeliveryAnswer`), from what each sender counted in Valkey:
/// nothing is said of delivery when Valkey could not be read.
async fn collect_delivery(state: &AdminState) -> delivery_ledger::DeliveryAnswer {
    let now = Utc::now();
    let Some(ledger) = state.delivery_ledger() else {
        return delivery_ledger::unchecked_answer(now);
    };
    match ledger.read(now).await {
        Ok(read) => delivery_ledger::summarize(&read, now),
        Err(err) => {
            tracing::warn!("Could not read how notifications were delivered: {err}");
            delivery_ledger::unchecked_answer(now)
        }
    }
}

/// What the support bundle keeps of delivery (`getDeliveryBundle`): the same
/// answer, and each of the last 24 hours' counts by the hour, the oldest first.
pub(crate) async fn collect_delivery_bundle(state: &AdminState) -> Value {
    let now = Utc::now();
    let read = match state.delivery_ledger() {
        Some(ledger) => ledger.read(now).await.map_err(|err| {
            tracing::warn!("Could not read how notifications were delivered: {err}");
        }),
        None => Err(()),
    };
    let (answer, hours) = match read {
        Ok(read) => (
            delivery_ledger::summarize(&read, now),
            delivery_ledger::hour_buckets(&read, now),
        ),
        Err(()) => (delivery_ledger::unchecked_answer(now), Vec::new()),
    };
    let mut bundle = serde_json::to_value(answer).unwrap_or(Value::Null);
    if let Some(fields) = bundle.as_object_mut() {
        fields.insert(
            "hours".to_string(),
            serde_json::to_value(hours).unwrap_or_else(|_| json!([])),
        );
    }
    bundle
}

pub(crate) async fn handle_get_delivery(State(state): State<AdminState>) -> Response {
    json_ok(serde_json::to_value(collect_delivery(&state).await).unwrap_or(Value::Null))
}

/// When OneUptime was not receiving data in the last `days`, and the
/// telemetry it accepted and lost, or that its records could not be read.
pub(crate) async fn collect_receiving(state: &AdminState, days: i64) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return receiving_history::unchecked_json(days);
    };
    match receiving_history::read_receiving_history(pool, days).await {
        Ok(history) => history.to_json(),
        Err(err) => {
            tracing::error!(error = %err, "Could not read when OneUptime was not receiving.");
            receiving_history::unchecked_json(days)
        }
    }
}

pub(crate) async fn handle_get_receiving(
    State(state): State<AdminState>,
    Query(query): Query<DaysQuery>,
) -> Response {
    json_ok(collect_receiving(&state, receiving_history::read_days(query.days)).await)
}

// ---------------------------------------------------------------------------
// 12. PostgreSQL Lock Waits (`GET /api/admin/health/postgres-lock-waits`)
// ---------------------------------------------------------------------------

/// The sessions that wait for a lock and those that hold it, the longest
/// waiting first (`getPostgresLockWaits`): not checked when they could not be
/// read, never none. A statement is shown cut, without the secrets it may hold.
pub(crate) async fn handle_get_postgres_lock_waits(State(state): State<AdminState>) -> Response {
    let unchecked = || json_ok(json!({ "checked": false, "waits": [] }));
    let Some(pool) = state.postgres_pool() else {
        return unchecked();
    };
    match read_postgres_lock_waits(pool).await {
        Ok(waits) => json_ok(json!({ "checked": true, "waits": waits })),
        Err(err) => {
            tracing::error!(error = %err, "Could not read PostgreSQL's lock waits.");
            unchecked()
        }
    }
}

async fn read_postgres_lock_waits(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT w.pid AS waiting_pid,
                  ROUND(EXTRACT(EPOCH FROM (now() - w.query_start)))::float8 AS waiting_seconds,
                  concat_ws(': ', w.wait_event_type, w.wait_event) AS wait_event,
                  LEFT(w.query, 300) AS waiting_query,
                  b.pid AS blocking_pid,
                  b.state AS blocking_state,
                  ROUND(EXTRACT(EPOCH FROM (now() - COALESCE(b.xact_start, b.query_start))))::float8 AS blocking_seconds,
                  LEFT(b.query, 300) AS blocking_query
           FROM pg_stat_activity w
           JOIN LATERAL unnest(pg_blocking_pids(w.pid)) AS blocker(pid) ON true
           JOIN pg_stat_activity b ON b.pid = blocker.pid
           WHERE w.pid <> pg_backend_pid()
           ORDER BY waiting_seconds DESC NULLS LAST
           LIMIT 20"#,
    )
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let text = |name: &str| -> Result<Option<String>, sqlx::Error> {
                Ok(row
                    .try_get::<Option<String>, _>(name)?
                    .filter(|text| !text.trim().is_empty()))
            };
            let statement = |name: &str| -> Result<Option<String>, sqlx::Error> {
                Ok(text(name)?.map(|query| ou_log_redaction::redact_log_string(&query)))
            };
            Ok(json!({
                "waitingPid": row.try_get::<i32, _>("waiting_pid")?,
                "waitingSeconds": row.try_get::<Option<f64>, _>("waiting_seconds")?,
                "waitEvent": text("wait_event")?,
                "waitingQuery": statement("waiting_query")?,
                "blockingPid": row.try_get::<i32, _>("blocking_pid")?,
                "blockingState": text("blocking_state")?,
                "blockingSeconds": row.try_get::<Option<f64>, _>("blocking_seconds")?,
                "blockingQuery": statement("blocking_query")?,
            }))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 13. Scheduled Jobs (`GET /api/admin/health/scheduled-jobs`)
// ---------------------------------------------------------------------------

/// Every scheduled job with what its runs say of it, the worst first, or why
/// they could not be listed.
async fn collect_scheduled_jobs(state: &AdminState) -> Value {
    let now = Utc::now();
    let read = match state.scheduled_jobs() {
        Some(jobs) => jobs.read(now).await,
        None => Err(ScheduledJobsUnread::NoJobsHere),
    };
    if let Err(ScheduledJobsUnread::RecordsUnreadable(err)) = &read {
        tracing::error!(error = %err, "Could not read when the scheduled jobs last ran.");
    }
    scheduled_jobs_answer(&read, now)
}

pub(crate) async fn handle_get_scheduled_jobs(State(state): State<AdminState>) -> Response {
    json_ok(collect_scheduled_jobs(&state).await)
}

// ---------------------------------------------------------------------------
// 14. Visitor Addresses (`GET /api/admin/health/visitor-addresses`)
// ---------------------------------------------------------------------------

/// The private addresses several people signed in from in the last 30 days,
/// how many there are and the most shared of them (`getSharedVisitorAddresses`),
/// as the support bundle's `visitorAddresses` holds them.
pub(crate) async fn handle_get_visitor_addresses(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> Response {
    match crate::support_bundle::visitor_addresses(&state, Utc::now()).await {
        Ok(report) => json_ok(report),
        Err(err) => {
            tracing::error!("Could not read the visitor addresses: {err}");
            server_error(&headers, "The visitor addresses could not be read.")
        }
    }
}

// ---------------------------------------------------------------------------
// 15. Network (`GET /api/admin/health/network` & `POST /api/admin/health/network`)
// ---------------------------------------------------------------------------

/// How long each of the page's reads may take (`NETWORK_PAGE_READ_TIMEOUT_MS`):
/// one that takes longer is shown as not read, so the page answers within
/// seconds whatever is slow.
const NETWORK_PAGE_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// One of the page's reads, within [`NETWORK_PAGE_READ_TIMEOUT`] (`readWithin`):
/// `None` when it fails or takes longer, said in the log.
async fn read_within<T, E: std::fmt::Display>(
    read: impl std::future::Future<Output = Result<T, E>>,
    what: &str,
) -> Option<T> {
    match tokio::time::timeout(NETWORK_PAGE_READ_TIMEOUT, read).await {
        Ok(Ok(value)) => Some(value),
        Ok(Err(err)) => {
            tracing::error!("Network & domains could not read {what}: {err}");
            None
        }
        Err(_) => {
            tracing::warn!(
                "Network & domains: {what} took over {} ms to read, and is shown as not read.",
                NETWORK_PAGE_READ_TIMEOUT.as_millis()
            );
            None
        }
    }
}

/// The page around what the Network check found (`readNetworkPage`): the
/// address check this request ran (`address`), else the last one, HOST's
/// certificate, the visitor addresses and the custom domains, each within its
/// time; none runs a check.
pub(crate) async fn read_network_page(
    state: &AdminState,
    network: Option<crate::network_check::NetworkCheckResult>,
    address: Option<crate::address_check::AddressCheckResult>,
) -> crate::network_page::NetworkPageAnswer {
    use crate::network_page::{
        build, read_custom_domain_certificate_counts, read_custom_domain_counts, NetworkPageFacts,
        NetworkPageVisitors, VisitorAddress,
    };
    let now = Utc::now();
    let settings = state.health_settings();
    let tls = &settings.tls_certificates;
    let pool = state.postgres_pool();
    let cache = state.cache_backend().map(|cache| cache.as_ref());
    let unread = || async { Err::<(), String>("PostgreSQL is not attached".to_string()) };
    let (address, served, visitors, counts, certificates, issues) = tokio::join!(
        async {
            match address {
                Some(ran) => Some(ran),
                None => read_within(
                    async { Ok::<_, String>(state.address_check_store().read(now).await) },
                    "the last address check",
                )
                .await
                .flatten(),
            }
        },
        read_within(
            async {
                Ok::<_, String>(
                    crate::tls_certificates::check_served_certificate(tls, now, false).await,
                )
            },
            "the certificate people get at HOST",
        ),
        read_within(
            async {
                match pool {
                    Some(pool) => {
                        crate::shared_visitor_addresses::read_shared_visitor_addresses(pool, now)
                            .await
                            .map(Some)
                    }
                    None => Ok(None),
                }
            },
            "the visitor addresses",
        ),
        read_within(
            async {
                match pool {
                    Some(pool) => read_custom_domain_counts(pool)
                        .await
                        .map_err(|err| err.to_string()),
                    None => unread().await.map(|()| Default::default()),
                }
            },
            "the custom domains",
        ),
        read_within(
            async {
                match pool {
                    Some(pool) => read_custom_domain_certificate_counts(pool, cache, tls, now)
                        .await
                        .map_err(|err| err.to_string()),
                    None => unread().await.map(|()| Default::default()),
                }
            },
            "the custom domains' certificates",
        ),
        read_within(
            async {
                match pool {
                    Some(pool) => {
                        crate::tls_certificates::read_primary_host_tls_certificate_issues(
                            pool, cache, tls, now,
                        )
                        .await
                        .map_err(|err| err.to_string())
                    }
                    None => unread().await.map(|()| Vec::new()),
                }
            },
            "HOST's certificate",
        ),
    );
    let visitors = NetworkPageVisitors {
        trusted_proxy_hops: settings.trusted_proxy_hops,
        window_days: crate::shared_visitor_addresses::WINDOW_DAYS,
        shared_addresses: visitors.flatten().map(|addresses| {
            addresses
                .into_iter()
                .map(|entry| VisitorAddress {
                    address: entry.address,
                    people: entry.people,
                })
                .collect()
        }),
    };
    // HTTP_PROTOCOL://HOST, as the server is set up: the address people open
    // (`AddressCheck.targetOf`), when HOST is one.
    let public_address = crate::network_page::public_address_of(&state.ingress.host, tls.is_https);
    build(
        NetworkPageFacts {
            install_kind: Some(settings.install_kind),
            public_address,
            address,
            served_certificate: served.flatten(),
            visitors: Some(visitors),
            custom_domain_counts: counts,
            custom_domain_certificates: certificates,
            tls_certificate_issues: issues,
            network,
        },
        now,
    )
}

/// `{ result, page }`: what the Network check found, or null when none ran in
/// the last day, and Network & domains built around it - with the address
/// check this request ran, else the last one (`answerNetworkCheck`).
async fn network_answer(
    state: &AdminState,
    result: Option<crate::network_check::NetworkCheckResult>,
    address: Option<crate::address_check::AddressCheckResult>,
) -> Value {
    let page = read_network_page(state, result.clone(), address).await;
    json!({
        "result": result,
        "page": page,
    })
}

/// `GET /api/admin/health/network`: what the last check found, kept for a day,
/// never a new one - loading the Health page, the doctor and the support
/// bundle only read.
pub(crate) async fn handle_get_network(State(state): State<AdminState>) -> Response {
    let result = state.network_check_store().read(Utc::now()).await;
    json_ok(network_answer(&state, result, None).await)
}

/// An address check now, kept for a day; one under way in this process is
/// joined (`runAddressCheck`). `None` when this process cannot make one.
async fn run_address_check(state: &AdminState) -> Option<crate::address_check::AddressCheckResult> {
    let options = Arc::clone(state.address_check_options()?);
    Some(
        state
            .address_check_store()
            .run(async move { crate::address_check::run(&options).await })
            .await,
    )
}

/// Whether a POST asks for the address check too: Network & domains' Run again
/// (`asksForAddressCheck`).
fn asks_for_address_check(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|body| body.get("address").and_then(Value::as_bool))
        == Some(true)
}

/// `POST /api/admin/health/network`: a Network check now, of the hosts this
/// server's settings use, kept for a day (`runNetworkCheck`); with a body that
/// asks for it (`{ address: true }`), the address check beside it. One that
/// cannot run leaves the page reading the last one, so the Network check's
/// answer still comes.
pub(crate) async fn handle_post_network(
    State(state): State<AdminState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(source) = state.network_settings() else {
        return server_error(
            &headers,
            "The Network check cannot read this server's settings in this process.",
        );
    };
    let settings = match source.read().await {
        Ok(settings) => settings,
        Err(err) => {
            tracing::error!("The Network check could not read this server's settings: {err}");
            return server_error(
                &headers,
                "The Network check could not read this server's settings.",
            );
        }
    };
    let targets = crate::network_targets::build(&settings);
    let options = Arc::clone(state.network_check_options());
    let (result, address) = tokio::join!(
        state
            .network_check_store()
            .run(async move { crate::network_check::run(targets, &options).await }),
        async {
            if !asks_for_address_check(&body) {
                return None;
            }
            let ran = run_address_check(&state).await;
            if ran.is_none() {
                tracing::error!("Network & domains could not run the address check: this process cannot make it.");
            }
            ran
        }
    );
    json_ok(network_answer(&state, Some(result), address).await)
}

// ---------------------------------------------------------------------------
// 16. Support Bundle (`GET` & `POST /api/admin/health/support-bundle`)
// ---------------------------------------------------------------------------

/// Parses RFC 9110 `Accept-Encoding` quality values to check whether the
/// caller accepts `gzip` (matching Express `req.acceptsEncodings("gzip")`).
pub(crate) fn accepts_gzip(headers: &HeaderMap) -> bool {
    let mut explicit_gzip: Option<f32> = None;
    let mut wildcard: Option<f32> = None;

    for raw in headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
    {
        for item in raw.split(',') {
            let mut parts = item.split(';');
            let Some(coding) = parts.next().map(|s| s.trim().to_ascii_lowercase()) else {
                continue;
            };
            if coding.is_empty() {
                continue;
            }
            let mut q = 1.0_f32;
            for param in parts {
                let param = param.trim();
                if let Some((k, v)) = param.split_once('=') {
                    if k.trim().eq_ignore_ascii_case("q") {
                        if let Ok(parsed) = v.trim().parse::<f32>() {
                            if parsed.is_finite() {
                                q = parsed.clamp(0.0, 1.0);
                            }
                        }
                    }
                }
            }
            if coding == "gzip" || coding == "x-gzip" {
                explicit_gzip = Some(explicit_gzip.map_or(q, |prev| prev.max(q)));
            } else if coding == "*" {
                wildcard = Some(wildcard.map_or(q, |prev| prev.max(q)));
            }
        }
    }

    match explicit_gzip {
        Some(q) => q > 0.0,
        None => wildcard.is_some_and(|q| q > 0.0),
    }
}

/// The support bundle ([`crate::support_bundle`]): every section the Support
/// Bundle page lists, as Node's held them, compressed with gzip off the async
/// runtime when the caller accepts gzip, and always marked `no-store` with
/// `Vary: Accept-Encoding` (`SupportBundleResponse.ts`).
pub(crate) async fn handle_support_bundle(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> Response {
    let bundle = crate::support_bundle::build(&state).await;
    let raw = serde_json::to_vec(&bundle).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp_headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));

    if accepts_gzip(&headers) {
        let raw_for_gzip = raw.clone();
        let compressed = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, std::io::Error> {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&raw_for_gzip)?;
            encoder.finish()
        })
        .await;
        match compressed {
            Ok(Ok(gzipped)) => {
                resp_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
                if let Ok(len) = HeaderValue::from_str(&gzipped.len().to_string()) {
                    resp_headers.insert(header::CONTENT_LENGTH, len);
                }
                return (StatusCode::OK, resp_headers, gzipped).into_response();
            }
            Ok(Err(err)) => {
                tracing::error!(
                    error = %err,
                    "AdminHealth: failed to gzip support bundle; serving uncompressed JSON"
                );
            }
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "AdminHealth: gzip task panicked for support bundle; serving uncompressed JSON"
                );
            }
        }
    }

    if let Ok(len) = HeaderValue::from_str(&raw.len().to_string()) {
        resp_headers.insert(header::CONTENT_LENGTH, len);
    }
    (StatusCode::OK, resp_headers, raw).into_response()
}

// ---------------------------------------------------------------------------
// 17. Cluster-Key Routes: `POST /backup-run`, `POST /host-checks`, `POST /address-check`
// ---------------------------------------------------------------------------

const HOST_CHECKS_FINDINGS_LIMIT: usize = 50;
const HOST_CHECKS_SKIPPED_LIMIT: usize = 20;

fn host_checks_source_of_tool(tool: &str) -> &'static str {
    match tool {
        "diagnose-sh" => "cluster",
        _ => "host",
    }
}

fn read_backup_restore_seconds(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_u64)
}

fn read_backup_restore_outcome(value: Option<&Value>) -> Option<&'static str> {
    match value.and_then(Value::as_str) {
        Some("ok") => Some("ok"),
        Some("failed") => Some("failed"),
        Some("unchecked") => Some("unchecked"),
        _ => None,
    }
}

fn read_iso_timestamp(value: Option<&Value>) -> Option<String> {
    let raw = value.and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc).to_rfc3339())
}

fn merge_backup_restore_checks(
    previous_checks: Option<&Value>,
    outcome: Option<&str>,
    restore_seconds: Option<u64>,
    is_scheduled: bool,
    now_iso: &str,
) -> Option<Value> {
    let prev = previous_checks
        .and_then(Value::as_object)
        .filter(|obj| obj.get("isScheduled").and_then(Value::as_bool).is_some());

    if prev.is_none() && outcome.is_none() && !is_scheduled {
        return None;
    }

    let mut first_at = prev.and_then(|p| read_iso_timestamp(p.get("firstAt")));
    let mut passed = prev.and_then(|p| {
        let obj = p.get("passed")?.as_object()?;
        let at = read_iso_timestamp(obj.get("at"))?;
        Some(json!({
            "at": at,
            "restoreSeconds": read_backup_restore_seconds(obj.get("restoreSeconds")),
        }))
    });
    let mut not_passed = prev.and_then(|p| {
        let obj = p.get("notPassed")?.as_object()?;
        let at = read_iso_timestamp(obj.get("at"))?;
        Some(json!({
            "at": at,
            "couldNotRun": obj.get("couldNotRun").and_then(Value::as_bool).unwrap_or(false),
        }))
    });

    if let Some(outcome) = outcome {
        if first_at.is_none() {
            first_at = Some(now_iso.to_string());
        }
        if outcome == "ok" {
            passed = Some(json!({
                "at": now_iso,
                "restoreSeconds": restore_seconds,
            }));
            not_passed = None;
        } else {
            not_passed = Some(json!({
                "at": now_iso,
                "couldNotRun": outcome == "unchecked",
            }));
        }
    }

    Some(json!({
        "isScheduled": is_scheduled,
        "firstAt": first_at,
        "passed": passed,
        "notPassed": not_passed,
    }))
}

fn is_kept_backup_run_newer(
    previous: Option<&Value>,
    run_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    let Some(kept_at_str) = previous
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("at"))
        .and_then(Value::as_str)
    else {
        return false;
    };
    let Ok(kept_at) = DateTime::parse_from_rfc3339(kept_at_str) else {
        return false;
    };
    let kept_at_utc = kept_at.with_timezone(&Utc);
    kept_at_utc <= now && kept_at_utc > run_at
}

fn build_backup_script_run_record(
    parsed: &Value,
    succeeded: bool,
    size_in_bytes: Option<u64>,
    finished_at: Option<DateTime<Utc>>,
    source: Option<String>,
    previous: Option<&Value>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, Value) {
    let at_dt = match finished_at {
        Some(dt) if dt <= now => dt,
        _ => now,
    };
    let at = at_dt.to_rfc3339();
    let now_iso = now.to_rfc3339();

    let verified = if succeeded {
        read_backup_restore_outcome(parsed.get("verified"))
    } else {
        None
    };
    let verify_seconds = if verified.is_some_and(|v| v != "unchecked") {
        read_backup_restore_seconds(parsed.get("verifySeconds"))
    } else {
        None
    };
    let verify_weekly = parsed.get("verifyWeekly").and_then(Value::as_bool) == Some(true);

    let restore_checks = if source.as_deref() == Some("kubernetes") {
        None
    } else {
        merge_backup_restore_checks(
            previous.and_then(|p| p.get("restoreChecks")),
            verified,
            verify_seconds,
            verify_weekly,
            &now_iso,
        )
    };

    let clickhouse = match parsed.get("clickhouse").and_then(Value::as_str) {
        Some(v @ ("ok" | "failed" | "skipped")) => Some(v),
        _ => None,
    };
    let refused = if !succeeded {
        match parsed.get("refused").and_then(Value::as_str) {
            Some("no-room") => Some("no-room"),
            _ => None,
        }
    } else {
        None
    };
    let offsite = match parsed.get("offsite").and_then(Value::as_str) {
        Some(v @ ("ok" | "failed" | "skipped" | "clickhouse-not-copied")) => Some(v),
        _ => None,
    };

    let mut obj = serde_json::Map::new();
    obj.insert("at".to_string(), json!(at));
    obj.insert("succeeded".to_string(), json!(succeeded));
    obj.insert(
        "sizeInBytes".to_string(),
        json!(if succeeded { size_in_bytes } else { None }),
    );
    if let Some(v) = clickhouse {
        obj.insert("clickhouse".to_string(), json!(v));
    } else if parsed.get("clickhouse").is_some() {
        obj.insert(
            "clickhouse".to_string(),
            parsed.get("clickhouse").cloned().unwrap_or(Value::Null),
        );
    }
    if let Some(v) = refused {
        obj.insert("refused".to_string(), json!(v));
    }
    if let Some(v) = offsite {
        obj.insert("offsite".to_string(), json!(v));
    }
    if let Some(v) = verified {
        obj.insert("verified".to_string(), json!(v));
    }
    if let Some(v) = verify_seconds {
        obj.insert("verifySeconds".to_string(), json!(v));
    }
    if verify_weekly {
        obj.insert("verifyWeekly".to_string(), json!(true));
    }
    if let Some(checks) = restore_checks {
        obj.insert("restoreChecks".to_string(), checks);
    }
    if let Some(src) = source {
        obj.insert("source".to_string(), json!(src));
    }

    (at_dt, Value::Object(obj))
}

fn merge_host_checks_state(existing: Option<Value>, source: &str, mut report: Value) -> Value {
    let mut map = existing
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if report.get("everyMinutes").is_none_or(Value::is_null) {
        if let Some(prev_every) = map
            .get(source)
            .and_then(Value::as_object)
            .and_then(|p| p.get("everyMinutes"))
            .cloned()
        {
            if let Some(obj) = report.as_object_mut() {
                obj.insert("everyMinutes".to_string(), prev_every);
            }
        }
    }
    map.insert(source.to_string(), report);
    Value::Object(map)
}

fn remove_host_checks_source(existing: Option<Value>, source: &str, tool: &str) -> (Value, bool) {
    let mut map = existing
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let removed_source = map.remove(source).is_some();
    let removed_tool = map.remove(tool).is_some();
    (Value::Object(map), removed_source || removed_tool)
}

pub(crate) async fn handle_post_backup_run(
    State(state): State<AdminState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return bad_data(
                &headers,
                "Say how the backup went: succeeded, true or false, and the size of the dump in bytes. When said, finishedAt is an ISO date, such as 2026-12-04T03:00:00Z, and source is kubernetes.",
            );
        }
    };

    let Some(succeeded) = parsed.get("succeeded").and_then(Value::as_bool) else {
        return bad_data(
            &headers,
            "Say how the backup went: succeeded, true or false, and the size of the dump in bytes. When said, finishedAt is an ISO date, such as 2026-12-04T03:00:00Z, and source is kubernetes.",
        );
    };

    let size_in_bytes = match parsed.get("sizeInBytes") {
        Some(Value::Number(n)) => match n.as_u64() {
            Some(v) => Some(v),
            None => {
                return bad_data(
                    &headers,
                    "Say how the backup went: succeeded, true or false, and the size of the dump in bytes.",
                );
            }
        },
        Some(Value::Null) | None if !succeeded => None,
        _ => {
            return bad_data(
                &headers,
                "Say how the backup went: succeeded, true or false, and the size of the dump in bytes.",
            );
        }
    };

    let finished_at = match parsed.get("finishedAt") {
        Some(Value::String(raw)) => match DateTime::parse_from_rfc3339(raw) {
            Ok(dt) => Some(dt.with_timezone(&Utc)),
            Err(_) => {
                return bad_data(
                    &headers,
                    "finishedAt must be a valid ISO-8601 timestamp (e.g. 2026-12-04T03:00:00Z).",
                );
            }
        },
        Some(Value::Null) | None => None,
        _ => {
            return bad_data(
                &headers,
                "finishedAt must be a valid ISO-8601 timestamp (e.g. 2026-12-04T03:00:00Z).",
            );
        }
    };

    let source = match parsed.get("source") {
        Some(Value::String(s)) if s == "kubernetes" || s == "docker-compose" => Some(s.clone()),
        Some(Value::Null) | None => None,
        _ => {
            return bad_data(
                &headers,
                "When said, source must be kubernetes or docker-compose.",
            );
        }
    };

    let now = Utc::now();
    let previous = match state.postgres_pool() {
        Some(pool) => match sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "backupScriptLastRun" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
        )
        .fetch_optional(pool)
        .await
        {
            Ok(opt) => opt.flatten().or_else(|| state.last_backup_run()),
            Err(err) => {
                tracing::warn!(error = %err, "Backups: could not read previous backupScriptLastRun; restore checks start again.");
                state.last_backup_run()
            }
        },
        None => state.last_backup_run(),
    };

    let (run_at, record) = build_backup_script_run_record(
        &parsed,
        succeeded,
        size_in_bytes,
        finished_at,
        source,
        previous.as_ref(),
        now,
    );

    if is_kept_backup_run_newer(previous.as_ref(), run_at, now) {
        if let Some(prev) = previous {
            let prev_at = prev
                .get("at")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let prev_succeeded = prev
                .get("succeeded")
                .and_then(Value::as_bool)
                .unwrap_or(succeeded);
            return json_ok(json!({
                "recorded": true,
                "at": prev_at,
                "succeeded": prev_succeeded,
            }));
        }
    }

    if let Some(pool) = state.postgres_pool() {
        if let Err(err) = sqlx::query(
            r#"UPDATE "GlobalConfig" SET "backupScriptLastRun" = $1, "updatedAt" = NOW() WHERE "deletedAt" IS NULL"#,
        )
        .bind(&record)
        .execute(pool)
        .await
        {
            tracing::error!(error = %err, "failed to persist backupScriptLastRun to GlobalConfig");
            return server_error(&headers, "Failed to save backup check-in.");
        }
    }

    state.set_last_backup_run(record.clone());

    json_ok(json!({
        "recorded": true,
        "at": record["at"],
        "succeeded": succeeded,
    }))
}

pub(crate) async fn handle_post_host_checks(
    State(state): State<AdminState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return bad_data(
                &headers,
                "Send the doctor's report as { everyMinutes, report } or { stopped: true, tool }.",
            );
        }
    };

    if parsed.get("stopped").and_then(Value::as_bool) == Some(true) {
        let Some(tool) = parsed
            .get("tool")
            .and_then(Value::as_str)
            .filter(|t| ALLOWED_HOST_CHECK_TOOLS.contains(t))
        else {
            return bad_data(
                &headers,
                "When stopped is true, tool must be npm-run-doctor, diagnose-sh, or quickstart-doctor.",
            );
        };
        let source_key = host_checks_source_of_tool(tool);
        let mut forgotten = state.forget_host_check(tool) | state.forget_host_check(source_key);
        if let Some(pool) = state.postgres_pool() {
            let existing: Option<Value> = match sqlx::query_scalar::<_, Option<Value>>(
                r#"SELECT "hostChecks" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
            )
            .fetch_optional(pool)
            .await
            {
                Ok(opt) => opt.flatten(),
                Err(err) => {
                    tracing::error!(error = %err, "failed to read hostChecks from GlobalConfig");
                    return server_error(&headers, "Failed to update host checks.");
                }
            };
            let (updated, removed_db) = remove_host_checks_source(existing, source_key, tool);
            if removed_db {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "GlobalConfig" SET "hostChecks" = $1, "updatedAt" = NOW() WHERE "deletedAt" IS NULL"#,
                )
                .bind(&updated)
                .execute(pool)
                .await
                {
                    tracing::error!(error = %err, "failed to persist hostChecks removal to GlobalConfig");
                    return server_error(&headers, "Failed to update host checks.");
                }
                forgotten = true;
            }
        }
        return json_ok(json!({
            "source": tool,
            "forgotten": forgotten,
        }));
    }

    let every_minutes = match parsed.get("everyMinutes") {
        Some(Value::Null) | None => None,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(v) if ALLOWED_HOST_CHECKS_INTERVALS.contains(&v) => Some(v),
            _ => {
                return bad_data(
                    &headers,
                    "everyMinutes must be one of the allowed doctor schedule intervals, or null.",
                );
            }
        },
        _ => {
            return bad_data(
                &headers,
                "everyMinutes must be one of the allowed doctor schedule intervals, or null.",
            );
        }
    };

    let Some(report) = parsed.get("report").and_then(Value::as_object) else {
        return bad_data(
            &headers,
            "Send the doctor's report as { everyMinutes, report }: report must be an object with schemaVersion 1.",
        );
    };

    if report.get("schemaVersion").and_then(Value::as_i64) != Some(1) {
        return bad_data(&headers, "report.schemaVersion must be 1.");
    }

    let tool = report
        .get("tool")
        .and_then(Value::as_str)
        .filter(|t| ALLOWED_HOST_CHECK_TOOLS.contains(t))
        .unwrap_or("npm-run-doctor");
    let source_key = host_checks_source_of_tool(tool);

    // Strip details (which can hold log lines) when keeping host-check findings.
    let kept_findings: Vec<Value> = report
        .get("findings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|item| {
                    item.get("source")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s == "host")
                })
                .filter_map(|item| {
                    let level = item.get("level").and_then(Value::as_str)?;
                    if level != "fix" && level != "warn" {
                        return None;
                    }
                    Some(json!({
                        "id": item.get("id").and_then(Value::as_str).unwrap_or("unknown"),
                        "level": level,
                        "component": item.get("component").and_then(Value::as_str),
                        "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
                        "fix": item.get("fix").and_then(Value::as_str),
                    }))
                })
                .take(HOST_CHECKS_FINDINGS_LIMIT)
                .collect()
        })
        .unwrap_or_default();

    let kept_skipped: Vec<Value> = report
        .get("skipped")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|item| {
                    item.get("source")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s == "host")
                })
                .filter_map(|item| {
                    let id = item.get("id").and_then(Value::as_str)?;
                    let title = item.get("title").and_then(Value::as_str)?;
                    Some(json!({
                        "id": id,
                        "component": item.get("component").and_then(Value::as_str),
                        "title": title,
                    }))
                })
                .take(HOST_CHECKS_SKIPPED_LIMIT)
                .collect()
        })
        .unwrap_or_default();

    let received_at = Utc::now().to_rfc3339();
    let checked_at =
        read_iso_timestamp(report.get("checkedAt")).unwrap_or_else(|| received_at.clone());
    let findings_count = kept_findings.len();
    let report_entry = json!({
        "source": source_key,
        "receivedAt": received_at,
        "checkedAt": checked_at,
        "everyMinutes": every_minutes,
        "findings": kept_findings,
        "skipped": kept_skipped,
    });

    if let Some(pool) = state.postgres_pool() {
        let existing: Option<Value> = match sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "hostChecks" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
        )
        .fetch_optional(pool)
        .await
        {
            Ok(opt) => opt.flatten(),
            Err(err) => {
                tracing::error!(error = %err, "failed to read hostChecks from GlobalConfig");
                return server_error(&headers, "Failed to save host checks.");
            }
        };
        let merged = merge_host_checks_state(existing, source_key, report_entry.clone());
        if let Err(err) = sqlx::query(
            r#"UPDATE "GlobalConfig" SET "hostChecks" = $1, "updatedAt" = NOW() WHERE "deletedAt" IS NULL"#,
        )
        .bind(&merged)
        .execute(pool)
        .await
        {
            tracing::error!(error = %err, "failed to persist hostChecks to GlobalConfig");
            return server_error(&headers, "Failed to save host checks.");
        }
    }

    state.record_host_check(source_key, report_entry);

    json_ok(json!({
        "received": true,
        "source": tool,
        "receivedAt": received_at,
        "findings": findings_count,
    }))
}

/// `{ result, findings }`: what the address check found, and what it found
/// wrong, as OneUptime Health words it (`getAddressCheckAnswer`).
fn address_check_answer(
    state: &AdminState,
    result: Option<&crate::address_check::AddressCheckResult>,
) -> Value {
    let findings = crate::address_check_findings::address_check_findings(
        result,
        state.health_settings().install_kind,
    );
    json!({
        "result": result,
        "findings": findings,
    })
}

/// `POST /api/admin/health/address-check`, with the cluster key: `npm run
/// doctor` and diagnose.sh ask the server to open `HTTP_PROTOCOL://HOST` as a
/// visitor does - through the proxy, the load balancer or the CDN in front of
/// it - and to say what did not get through, kept for a day. The answer
/// carries what the check found, and its findings with the fix of the proxy it
/// named: each caller prints them as they are, so all say the same thing in
/// the same words (`answerAddressCheck`).
pub(crate) async fn handle_post_address_check(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> Response {
    let Some(result) = run_address_check(&state).await else {
        return server_error(&headers, "The address check cannot run in this process.");
    };
    json_ok(address_check_answer(&state, Some(&result)))
}

// ---------------------------------------------------------------------------
// 18. Health Actions (`POST /api/admin/health/actions/{kind}`)
// ---------------------------------------------------------------------------

/// The fixes OneUptime Health runs itself, when a master admin presses them
/// (`App/API/AdminHealthActions.ts`): `POST /api/admin/health/actions/<kind>`
/// with the fields the page sends (`INSTALLATION_HEALTH_ACTION_FIELDS`),
/// answering `InstallationHealthActionAnswer` - `{kind, isDone, words,
/// values}` and what the fix did. As Node's `answerInstallationHealthAction`:
/// the request read, what this server cannot run refused, then the master
/// admin's own session confirmed it's theirs (their password again, unless
/// they confirmed lately), then the fix run. Each fix that ran, or failed, is
/// recorded in OneUptime Health > Instance Logs. The kill and end fixes are
/// the Enterprise Edition's.
pub(crate) async fn handle_post_health_action(
    State(state): State<AdminState>,
    Path(kind): Path<String>,
    Extension(principal): Extension<MasterAdminPrincipal>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let payload: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return bad_data(&headers, "Request body must be valid JSON."),
        }
    };
    let user_id = principal.user_id.as_deref();

    if !HEALTH_ACTION_KINDS.contains(&kind.as_str()) {
        return bad_data(
            &headers,
            &format!(
                "OneUptime Health runs no fix named {kind}. Name one of: {}.",
                HEALTH_ACTION_KINDS.join(", ")
            ),
        );
    }
    if matches!(
        kind.as_str(),
        "kill-clickhouse-mutation" | "terminate-postgres-backend"
    ) && state.health_settings().is_enterprise_edition == Some(false)
    {
        return exception_answer(
            ExceptionCode::PaymentRequiredException,
            COMMUNITY_EDITION_REFUSAL,
            &request_id(&headers),
        );
    }

    let request = match read_action_request(&kind, &payload) {
        Ok(request) => request,
        Err(message) => return bad_data(&headers, &message),
    };

    // What this server cannot run is refused before anyone is asked for a password.
    if let Err(message) = assert_action_runs_here(&state, &request) {
        return bad_data(&headers, &message);
    }

    // Their password again, unless their session confirmed it's them lately.
    if let Err(refusal) = assert_session_confirmed(&state, &principal).await {
        return crate::answers::exception_answer_with_details(
            refusal.code,
            &refusal.message,
            &refusal.details,
            &request_id(&headers),
        );
    }

    let answer = match request {
        ActionRequest::EnableClickhousePruning { trigger, target } => {
            turn_on_clickhouse_pruning(&state, trigger, target, user_id).await
        }
        ActionRequest::SendTestEmail => send_test_email(&state, user_id).await,
        ActionRequest::RetryFailedJobs { queue } => retry_failed_jobs(&state, &queue).await,
        ActionRequest::RerunPendingMigrations => rerun_pending_migrations(&state, user_id).await,
        ActionRequest::AdoptEncryptionSecret => adopt_encryption_secret(&state, user_id).await,
        ActionRequest::KillClickhouseMutation {
            database,
            table,
            mutation,
        } => kill_clickhouse_mutation(&state, &database, &table, &mutation, user_id).await,
        ActionRequest::TerminatePostgresBackend { pid } => {
            terminate_postgres_backend(&state, pid, user_id).await
        }
    };

    let refusal = match answer {
        Ok(answer) => return json_ok(answer),
        Err(refusal) => refusal,
    };
    // What failed is recorded too: a retry's failure by its own trail.
    if kind != "retry-failed-jobs" {
        let label = crate::health_catalogue::catalogue()
            .action_words
            .get(kind.as_str())
            .map(|words| words.label.clone())
            .unwrap_or_else(|| kind.clone());
        let reason = crate::text::scrub_message(refusal.message());
        record_health_action_with(
            &state,
            &kind,
            false,
            "failed",
            &[
                ("action", log_term(&label, false)),
                ("reason", Value::String(reason)),
            ],
            user_id,
        )
        .await;
    }
    match refusal {
        ActionRefusal::BadData(message) => bad_data(&headers, &message),
        ActionRefusal::NotAuthenticated(message) => exception_answer(
            ExceptionCode::NotAuthenticatedException,
            &message,
            &request_id(&headers),
        ),
        ActionRefusal::Failed(message) => server_error(&headers, &message),
    }
}

/// Every fix OneUptime Health names (`InstallationHealthActionKind`).
const HEALTH_ACTION_KINDS: &[&str] = &[
    "enable-clickhouse-pruning",
    "send-test-email",
    "retry-failed-jobs",
    "rerun-pending-migrations",
    "adopt-encryption-secret",
    "kill-clickhouse-mutation",
    "terminate-postgres-backend",
];

/// What the Community Edition answers an Enterprise fix (`EnterpriseEdition.ts`).
const COMMUNITY_EDITION_REFUSAL: &str =
    "This is a OneUptime Enterprise Edition feature and is not available in the Community Edition.";

/// Why "Run the migrations again" does not run here: a migrate Job applies them.
pub const MIGRATIONS_APPLIED_BY_A_JOB: &str = "This server does not apply the migrations: RUN_DATABASE_MIGRATIONS_ON_BOOT is false, so a migrate Job applies them. Run the Job again, as OneUptime Health's fix says.";

/// Why adopting ENCRYPTION_SECRET did not run: PostgreSQL is not connected
/// (`ADOPTION_REFUSED_UNCONNECTED`).
pub const ADOPTION_REFUSED_UNCONNECTED: &str =
    "PostgreSQL is not connected: the database's key was not changed.";

/// A fix, as its request asks it (`InstallationHealthActionRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ActionRequest {
    EnableClickhousePruning {
        trigger: u8,
        target: u8,
    },
    SendTestEmail,
    RetryFailedJobs {
        queue: String,
    },
    RerunPendingMigrations,
    AdoptEncryptionSecret,
    KillClickhouseMutation {
        database: String,
        table: String,
        mutation: String,
    },
    TerminatePostgresBackend {
        pid: i32,
    },
}

/// The fix `kind` asks, with the fields of its request
/// (`readInstallationHealthActionRequest`); what is wrong with them otherwise.
fn read_action_request(kind: &str, payload: &Value) -> Result<ActionRequest, String> {
    match kind {
        "enable-clickhouse-pruning" => {
            let trigger = read_percent(payload.get("triggerPercent"), "pruning trigger")?;
            let target = read_percent(payload.get("targetPercent"), "pruning target")?;
            if target >= trigger {
                return Err(
                    "The pruning target must be lower than the pruning trigger.".to_string(),
                );
            }
            Ok(ActionRequest::EnableClickhousePruning { trigger, target })
        }
        "retry-failed-jobs" => payload
            .get("queue")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|queue| is_queue_name(queue))
            .map(|queue| ActionRequest::RetryFailedJobs {
                queue: queue.to_string(),
            })
            .ok_or_else(|| {
                "Name the queue whose failed jobs to retry, as the Background Queues page lists it."
                    .to_string()
            }),
        "kill-clickhouse-mutation" => Ok(ActionRequest::KillClickhouseMutation {
            database: read_clickhouse_name(payload.get("database"), "database")?,
            table: read_clickhouse_name(payload.get("table"), "table")?,
            mutation: read_clickhouse_name(payload.get("mutation"), "mutation")?,
        }),
        "terminate-postgres-backend" => read_pid(payload.get("pid"))
            .map(|pid| ActionRequest::TerminatePostgresBackend { pid })
            .ok_or_else(|| {
                "Name the PostgreSQL process to end by its process ID, as the PostgreSQL page lists it."
                    .to_string()
            }),
        "send-test-email" => Ok(ActionRequest::SendTestEmail),
        "rerun-pending-migrations" => Ok(ActionRequest::RerunPendingMigrations),
        "adopt-encryption-secret" => Ok(ActionRequest::AdoptEncryptionSecret),
        other => Err(format!("OneUptime Health runs no fix named {other}.")),
    }
}

/// Refuses what this server cannot run, before anyone is asked for a
/// password (`assertInstallationHealthActionRunsHere`): the migrations,
/// where a migrate Job applies them; and adopting ENCRYPTION_SECRET while a
/// rotation is under way, which marks the database as the new key's itself.
fn assert_action_runs_here(state: &AdminState, request: &ActionRequest) -> Result<(), String> {
    match request {
        ActionRequest::AdoptEncryptionSecret if state.encryption_secrets().previous().is_some() => {
            Err(ou_ops::encryption_secret::ADOPTION_REFUSED_WHILE_ROTATING_MESSAGE.to_string())
        }
        ActionRequest::RerunPendingMigrations if !state.applies_migrations() => {
            Err(MIGRATIONS_APPLIED_BY_A_JOB.to_string())
        }
        _ => Ok(()),
    }
}

/// The master admin's own session confirmed it's theirs lately
/// (`MasterAdminAuthorization.assertSessionConfirmed`): refused otherwise, and
/// when this server cannot ask - never a fix run unasked.
async fn assert_session_confirmed(
    state: &AdminState,
    principal: &MasterAdminPrincipal,
) -> Result<(), crate::health_actions::SessionRefusal> {
    let Some(confirmation) = state.session_confirmation() else {
        return Err(crate::health_actions::SessionRefusal {
            code: ExceptionCode::ServiceUnavailableException,
            message: crate::health_actions::SESSION_CONFIRMATION_UNAVAILABLE.to_string(),
            details: serde_json::Map::new(),
        });
    };
    confirmation
        .assert_confirmed(
            principal.user_id.as_deref(),
            principal.session_id.as_deref(),
        )
        .await
}

/// Why a fix did not run, or failed.
#[derive(Debug)]
enum ActionRefusal {
    /// This server cannot run it now (`BadDataException`).
    BadData(String),
    /// It needs the master admin signed in (`NotAuthenticatedException`).
    NotAuthenticated(String),
    /// It ran, and failed.
    Failed(String),
}

impl ActionRefusal {
    /// What the master admin is told.
    fn message(&self) -> &str {
        match self {
            Self::BadData(message) | Self::NotAuthenticated(message) | Self::Failed(message) => {
                message
            }
        }
    }
}

/// A whole number of percent from 1 to 100, as a number or as text (`readPercent`).
fn read_percent(value: Option<&Value>, what: &str) -> Result<u8, String> {
    let percent = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    percent
        .filter(|percent| percent.fract() == 0.0 && (1.0..=100.0).contains(percent))
        .and_then(|percent| u8::try_from(percent as i64).ok())
        .ok_or_else(|| format!("The {what} must be a whole number of percent from 1 to 100."))
}

/// A name as the ClickHouse page lists it: text of at most 200 characters (`readName`).
fn read_clickhouse_name(value: Option<&Value>, what: &str) -> Result<String, String> {
    match value.and_then(Value::as_str) {
        Some(name) if !name.trim().is_empty() && name.chars().count() <= 200 => {
            Ok(name.to_string())
        }
        _ => Err(format!(
            "Name the {what}, as the ClickHouse page lists it, in text of at most 200 characters."
        )),
    }
}

/// A PostgreSQL process ID, as a number or as text.
fn read_pid(value: Option<&Value>) -> Option<i32> {
    let pid = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) if !text.trim().is_empty() => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (pid.fract() == 0.0 && pid > 0.0 && pid <= f64::from(i32::MAX))
        .then(|| i32::try_from(pid as i64).ok())
        .flatten()
}

/// A queue's name, as the queues name themselves.
fn is_queue_name(queue: &str) -> bool {
    !queue.is_empty()
        && queue.len() <= 100
        && queue
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.'))
}

/// Text quoted for ClickHouse (`quoteClickhouseString`).
fn quote_clickhouse_string(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// The answer of a fix that ran.
fn action_answer(kind: &str, is_done: bool, words: Option<&str>, values: &[(&str, &str)]) -> Value {
    let values: serde_json::Map<String, Value> = values
        .iter()
        .map(|(key, value)| ((*key).to_string(), Value::String((*value).to_string())))
        .collect();
    json!({
        "kind": kind,
        "isDone": is_done,
        "words": words
            .map(|key| crate::health_catalogue::catalogue().action_done(key))
            .filter(|words| !words.is_empty()),
        "values": values,
    })
}

async fn turn_on_clickhouse_pruning(
    state: &AdminState,
    trigger: u8,
    target: u8,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            "PostgreSQL is not connected: automatic pruning was not turned on.".to_string(),
        ));
    };
    let saved: Option<bool> = sqlx::query_scalar(
        r#"UPDATE "GlobalConfig"
           SET "clickhouseDataPruningEnabled" = true,
               "clickhouseDataPruningThresholdPercent" = $1,
               "clickhouseDataPruningTargetPercent" = $2,
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
           RETURNING "clickhouseDataPruningEnabled""#,
    )
    .bind(i32::from(trigger))
    .bind(i32::from(target))
    .fetch_optional(pool)
    .await
    .map_err(|err| {
        tracing::error!(error = %err, "could not turn on automatic ClickHouse pruning");
        ActionRefusal::Failed(
            "Automatic pruning could not be turned on: the server's settings were not saved."
                .to_string(),
        )
    })?;
    if saved != Some(true) {
        return Err(ActionRefusal::Failed("Automatic pruning could not be turned on: the server's settings were not saved. Turn it on under ClickHouse capacity policy on the ClickHouse page of OneUptime Health.".to_string()));
    }
    let (trigger, target) = (trigger.to_string(), target.to_string());
    let values = [("trigger", trigger.as_str()), ("target", target.as_str())];
    record_health_action(
        state,
        "enable-clickhouse-pruning",
        true,
        "pruningOn",
        &values,
        user_id,
    )
    .await;
    Ok(action_answer(
        "enable-clickhouse-pruning",
        true,
        Some("pruningOn"),
        &values,
    ))
}

async fn retry_failed_jobs(state: &AdminState, queue: &str) -> Result<Value, ActionRefusal> {
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            "PostgreSQL is not connected: no failed job was retried.".to_string(),
        ));
    };
    let count = retry_queue_dead_letters(pool, Some(queue))
        .await
        .map_err(|err| {
            tracing::error!(error = %err, queue, "could not retry the queue's failed jobs");
            ActionRefusal::Failed(format!(
                "The failed jobs of the {queue} queue could not be retried."
            ))
        })?;
    let mut answer = action_answer("retry-failed-jobs", true, None, &[("queue", queue)]);
    answer["failedJobs"] = json!({
        "queue": queue,
        "job": Value::Null,
        "action": "retry",
        "count": count,
    });
    Ok(answer)
}

async fn kill_clickhouse_mutation(
    state: &AdminState,
    database: &str,
    table: &str,
    mutation: &str,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(ch) = state.clickhouse_client() else {
        return Err(ActionRefusal::BadData(
            "ClickHouse is not connected, so no mutation could be killed.".to_string(),
        ));
    };
    let filter = format!(
        "database = {} AND table = {} AND mutation_id = {}",
        quote_clickhouse_string(database),
        quote_clickhouse_string(table),
        quote_clickhouse_string(mutation)
    );
    let values = [
        ("mutation", mutation),
        ("database", database),
        ("table", table),
    ];
    #[derive(Deserialize)]
    struct Failing {
        #[serde(default)]
        failing: Value,
    }
    let failing = ch
        .query_json_rows::<Failing>(&format!(
            "SELECT count() AS failing FROM system.mutations WHERE {filter} AND is_done = 0 AND latest_fail_reason != ''"
        ))
        .await
        .map_err(|err| ActionRefusal::Failed(format!("ClickHouse did not say whether the mutation is failing: {err}")))?
        .first()
        .map(|row| parse_u64_json(&row.failing))
        .unwrap_or(0);
    if failing == 0 {
        return Ok(action_answer(
            "kill-clickhouse-mutation",
            false,
            Some("mutationNotFailing"),
            &values,
        ));
    }
    ch.execute(&format!("KILL MUTATION WHERE {filter}"))
        .await
        .map_err(|err| {
            ActionRefusal::Failed(format!("ClickHouse did not kill the mutation: {err}"))
        })?;
    record_health_action(
        state,
        "kill-clickhouse-mutation",
        true,
        "mutationKilled",
        &values,
        user_id,
    )
    .await;
    Ok(action_answer(
        "kill-clickhouse-mutation",
        true,
        Some("mutationKilled"),
        &values,
    ))
}

async fn terminate_postgres_backend(
    state: &AdminState,
    pid: i32,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            "PostgreSQL is not connected, so no process could be ended.".to_string(),
        ));
    };
    let pid_text = pid.to_string();
    let values = [("pid", pid_text.as_str())];
    let blocking: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
             SELECT 1 FROM pg_stat_activity w
             WHERE w.pid <> pg_backend_pid() AND $1::int = ANY(pg_blocking_pids(w.pid))
           ) AND $1::int <> pg_backend_pid()"#,
    )
    .bind(pid)
    .fetch_one(pool)
    .await
    .map_err(|err| {
        ActionRefusal::Failed(format!(
            "PostgreSQL did not say whether the process blocks others: {err}"
        ))
    })?;
    let ended = blocking
        && sqlx::query_scalar::<_, bool>("SELECT pg_terminate_backend($1::int)")
            .bind(pid)
            .fetch_one(pool)
            .await
            .map_err(|err| {
                ActionRefusal::Failed(format!("PostgreSQL did not end the process: {err}"))
            })?;
    if !ended {
        return Ok(action_answer(
            "terminate-postgres-backend",
            false,
            Some("processNotBlocking"),
            &values,
        ));
    }
    record_health_action(
        state,
        "terminate-postgres-backend",
        true,
        "processEnded",
        &values,
        user_id,
    )
    .await;
    Ok(action_answer(
        "terminate-postgres-backend",
        true,
        Some("processEnded"),
        &values,
    ))
}

/// Records a fix in OneUptime Health > Instance Logs and the server's log
/// (`InstallationHealthActionAudit.record`), with values that are text.
async fn record_health_action(
    state: &AdminState,
    kind: &str,
    is_succeeded: bool,
    words: &str,
    values: &[(&str, &str)],
    user_id: Option<&str>,
) {
    let values: Vec<(&str, Value)> = values
        .iter()
        .map(|(key, value)| (*key, Value::String((*value).to_string())))
        .collect();
    record_health_action_with(state, kind, is_succeeded, words, &values, user_id).await;
}

/// A term of Instance Logs' words, translated with the sentence it goes into
/// (`getInstanceHealthLogTerm`): `{translatableTerm, inSentence}`.
fn log_term(text: &str, in_sentence: bool) -> Value {
    crate::instance_health_log::term(text, in_sentence)
}

/// Records a fix in OneUptime Health > Instance Logs and the server's log
/// (`InstallationHealthActionAudit.record`): its sentence of
/// `INSTALLATION_HEALTH_ACTION_AUDIT_WORDS` with who ran it, in English in
/// the message and the server's log, and as template and values for the
/// reader's language; what it is about - each value that is text or a
/// number, and the action - in its metadata. A record that fails is said in
/// the server's log, and the fix's answer stands.
async fn record_health_action_with(
    state: &AdminState,
    kind: &str,
    is_succeeded: bool,
    words: &str,
    values: &[(&str, Value)],
    user_id: Option<&str>,
) {
    let event_type = match kind {
        "enable-clickhouse-pruning" => "ClickHousePruningTurnedOn",
        "send-test-email" => "TestEmailSent",
        "rerun-pending-migrations" => "PendingMigrationsRun",
        "kill-clickhouse-mutation" => "ClickHouseMutationKilled",
        "terminate-postgres-backend" => "PostgresProcessEnded",
        "adopt-encryption-secret" => "EncryptionSecretAdopted",
        _ => "",
    };
    let mut message_values = serde_json::Map::new();
    let mut metadata = serde_json::Map::new();
    for (key, value) in values {
        message_values.insert((*key).to_string(), value.clone());
        if value.is_string() || value.is_number() {
            metadata.insert((*key).to_string(), value.clone());
        }
    }
    message_values.insert("who".to_string(), crate::instance_health_log::who(user_id));
    metadata.insert("action".to_string(), Value::String(kind.to_string()));
    metadata.insert(
        "byUserId".to_string(),
        user_id.map_or(Value::Null, |id| Value::String(id.to_string())),
    );
    let entry = crate::instance_health_log::InstanceHealthLogEntry {
        event_type,
        status: if is_succeeded { "Succeeded" } else { "Failed" },
        template: crate::health_catalogue::catalogue()
            .action_audit(words)
            .to_string(),
        values: message_values,
        metadata: Value::Object(metadata),
        completed_at: Some(Utc::now()),
    };
    let message = entry.message();
    tracing::info!(action = kind, "{message}");

    if event_type.is_empty() {
        return;
    }
    let Some(pool) = state.postgres_pool() else {
        return;
    };
    if let Err(err) = entry.write(pool).await {
        tracing::error!(error = %err, "Could not record in OneUptime Health > Instance Logs that a master admin ran {kind}: the server's log above says so.");
    }
}

/// The test email, to the master admin who pressed it - never an address a
/// request names - through the server's email settings, as Settings >
/// Emails sends it (`sendTestEmail`): done once the mail server took it.
async fn send_test_email(
    state: &AdminState,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(user_id) = user_id else {
        return Err(ActionRefusal::NotAuthenticated(
            "Sign in again to send a test email to your own address.".to_string(),
        ));
    };
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            "PostgreSQL is not connected: no test email was sent.".to_string(),
        ));
    };
    let Some(test_email) = state.test_email() else {
        return Err(ActionRefusal::BadData(
            "This server cannot send email: no test email was sent. Send one from Settings > Emails."
                .to_string(),
        ));
    };
    let email: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "email" FROM "User" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| ActionRefusal::Failed(format!("Your account could not be read: {err}")))?;
    let email = email.flatten().filter(|email| !email.trim().is_empty());
    let Some(email) = email else {
        return Err(ActionRefusal::BadData(
            "Your account has no email address to send the test to. Send one to any address from Settings > Emails."
                .to_string(),
        ));
    };

    let test_send = test_email.send_test_email(&email).await;
    let result = test_send
        .get("result")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let is_done = result == "accepted";
    let to = test_send
        .get("to")
        .and_then(Value::as_str)
        .unwrap_or(&email)
        .to_string();
    let catalogue = crate::health_catalogue::catalogue();
    let sent_through = test_send
        .get("sentThrough")
        .and_then(Value::as_str)
        .filter(|through| !through.is_empty())
        .map_or_else(
            || log_term(catalogue.action_audit("theMailServer"), true),
            |through| Value::String(through.to_string()),
        );
    let reason = test_send
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .map_or_else(
            || log_term(catalogue.action_audit("noReason"), false),
            |message| Value::String(message.to_string()),
        );
    let words = if is_done {
        "testEmailAccepted"
    } else if result == "not-set-up" {
        "testEmailNotSetUp"
    } else {
        "testEmailRefused"
    };
    record_health_action_with(
        state,
        "send-test-email",
        is_done,
        words,
        &[
            ("email", Value::String(to.clone())),
            ("sentThrough", sent_through),
            ("reason", reason),
        ],
        Some(user_id),
    )
    .await;
    let mut answer = action_answer(
        "send-test-email",
        is_done,
        (!is_done).then_some("testEmailNotSent"),
        &[("email", to.as_str())],
    );
    answer["testSend"] = test_send;
    Ok(answer)
}

/// The pending migrations, run now as a start of this server runs them -
/// under the locks every server takes for them, each asked about again under
/// them (`rerunPendingMigrations`). Only where this server applies the
/// migrations as it starts. Started, and answered at once: on a large
/// database they can take hours. The Migrations page shows how they go, and
/// a failure is recorded where it shows, as at a start.
async fn rerun_pending_migrations(
    state: &AdminState,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(runner) = state.migrations_runner() else {
        return Err(ActionRefusal::BadData(
            MIGRATIONS_APPLIED_BY_A_JOB.to_string(),
        ));
    };
    if !state.migration_run().start(runner) {
        return Ok(action_answer(
            "rerun-pending-migrations",
            true,
            Some("migrationsAlreadyRunning"),
            &[],
        ));
    }
    record_health_action(
        state,
        "rerun-pending-migrations",
        true,
        "migrationsStarted",
        &[],
        user_id,
    )
    .await;
    Ok(action_answer(
        "rerun-pending-migrations",
        true,
        Some("migrationsRunning"),
        &[],
    ))
}

/// How long the Health page's button reads stored values before it answers
/// (`ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS`): on a large database
/// the list may be longer, and the dry run in a terminal reads them all.
pub const ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS: u64 = 20;

/// Makes the ENCRYPTION_SECRET this server runs with the database's key
/// (#13026, `adoptEncryptionSecret`): the database's key check written with
/// it, and what still does not decrypt with it read - for
/// [`ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS`] at most, so the page
/// gets its answer - and listed in the answer. Recorded once it wrote the
/// check; a key that already was the database's changes nothing.
async fn adopt_encryption_secret(
    state: &AdminState,
    user_id: Option<&str>,
) -> Result<Value, ActionRefusal> {
    let Some(pool) = state.postgres_pool() else {
        return Err(ActionRefusal::BadData(
            ADOPTION_REFUSED_UNCONNECTED.to_string(),
        ));
    };
    let secrets = state.encryption_secrets();
    let result = ou_ops::encryption_secret::adopt_encryption_secret(
        pool,
        secrets.current(),
        secrets.previous(),
        true,
        Some(std::time::Duration::from_secs(
            ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS,
        )),
    )
    .await
    .map_err(ActionRefusal::Failed)?;
    if let Some(refusal) = result.refusal {
        return Err(ActionRefusal::BadData(refusal));
    }
    if result.is_written {
        let undecryptable: u64 = result.undecryptable.iter().map(|column| column.count).sum();
        record_health_action_with(
            state,
            "adopt-encryption-secret",
            true,
            "encryptionSecretAdopted",
            &[("undecryptable", json!(undecryptable))],
            user_id,
        )
        .await;
    }
    let seconds = ENCRYPTION_SECRET_ADOPTION_HEALTH_READ_SECONDS.to_string();
    let mut answer = action_answer(
        "adopt-encryption-secret",
        result.is_written,
        Some(if result.is_written {
            "encryptionSecretAdopted"
        } else {
            "encryptionSecretAlreadyTheKey"
        }),
        &[("seconds", seconds.as_str())],
    );
    answer["adoption"] = json!({
        "isWritten": result.is_written,
        "undecryptable": result.undecryptable,
        "isComplete": result.is_complete,
    });
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    #[test]
    fn backup_run_preserves_verification_and_merges_restore_checks() {
        let t1 = DateTime::parse_from_rfc3339("2026-12-10T03:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let check1 = json!({
            "succeeded": true,
            "sizeInBytes": 4096,
            "verified": "ok",
            "verifySeconds": 42,
            "verifyWeekly": true,
            "source": "docker-compose"
        });
        let (_, run1) = build_backup_script_run_record(
            &check1,
            true,
            Some(4096),
            None,
            Some("docker-compose".to_string()),
            None,
            t1,
        );
        assert_eq!(run1["verified"], "ok");
        assert_eq!(run1["verifySeconds"], 42);
        assert_eq!(run1["verifyWeekly"], true);
        assert_eq!(run1["restoreChecks"]["isScheduled"], true);
        assert_eq!(run1["restoreChecks"]["passed"]["restoreSeconds"], 42);
        assert!(run1["restoreChecks"]["notPassed"].is_null());

        // Subsequent nightly run without verification carries forward passed check.
        let t2 = t1 + ChronoDuration::days(1);
        let check2 = json!({
            "succeeded": true,
            "sizeInBytes": 8192,
            "verifyWeekly": true,
            "source": "docker-compose"
        });
        let (_, run2) = build_backup_script_run_record(
            &check2,
            true,
            Some(8192),
            None,
            Some("docker-compose".to_string()),
            Some(&run1),
            t2,
        );
        assert_eq!(run2["restoreChecks"]["isScheduled"], true);
        assert_eq!(run2["restoreChecks"]["passed"]["restoreSeconds"], 42);
        assert_eq!(run2["restoreChecks"]["firstAt"], t1.to_rfc3339());

        // A failed restore check is recorded beside the last pass.
        let t3 = t2 + ChronoDuration::days(1);
        let check3 = json!({
            "succeeded": true,
            "sizeInBytes": 8192,
            "verified": "failed",
            "verifyWeekly": true
        });
        let (_, run3) =
            build_backup_script_run_record(&check3, true, Some(8192), None, None, Some(&run2), t3);
        assert_eq!(run3["verified"], "failed");
        assert_eq!(run3["restoreChecks"]["notPassed"]["couldNotRun"], false);
        assert_eq!(run3["restoreChecks"]["passed"]["restoreSeconds"], 42);

        // Older check-in is not allowed to overwrite a newer kept run.
        assert!(is_kept_backup_run_newer(Some(&run3), t1, t3));
        assert!(!is_kept_backup_run_newer(Some(&run1), t3, t3));
    }

    #[test]
    fn host_checks_merge_keeps_other_sources_and_prior_schedule() {
        let initial = merge_host_checks_state(
            None,
            "host",
            json!({
                "source": "host",
                "everyMinutes": 15,
                "findings": []
            }),
        );
        let with_cluster = merge_host_checks_state(
            Some(initial),
            "cluster",
            json!({
                "source": "cluster",
                "everyMinutes": 30,
                "findings": []
            }),
        );
        assert_eq!(with_cluster["host"]["everyMinutes"], 15);
        assert_eq!(with_cluster["cluster"]["everyMinutes"], 30);

        // Manual run (everyMinutes: null) preserves existing schedule.
        let manual = merge_host_checks_state(
            Some(with_cluster),
            "host",
            json!({
                "source": "host",
                "everyMinutes": null,
                "findings": [{"id": "disk-low"}]
            }),
        );
        assert_eq!(manual["host"]["everyMinutes"], 15);
        assert_eq!(manual["cluster"]["everyMinutes"], 30);

        let (after_remove, removed) =
            remove_host_checks_source(Some(manual), "host", "npm-run-doctor");
        assert!(removed);
        assert!(after_remove.get("host").is_none());
        assert!(after_remove.get("cluster").is_some());
    }

    #[test]
    fn accepts_gzip_respects_rfc_quality_values() {
        let headers_with = |val: &str| {
            let mut map = HeaderMap::new();
            if let Ok(hv) = HeaderValue::from_str(val) {
                map.insert(header::ACCEPT_ENCODING, hv);
            }
            map
        };
        assert!(!accepts_gzip(&HeaderMap::new()));
        assert!(accepts_gzip(&headers_with("gzip")));
        assert!(accepts_gzip(&headers_with("deflate, gzip, br")));
        assert!(accepts_gzip(&headers_with("x-gzip;q=0.5")));
        assert!(accepts_gzip(&headers_with("*")));
        assert!(!accepts_gzip(&headers_with("br, deflate")));
        assert!(!accepts_gzip(&headers_with("gzip;q=0")));
        assert!(!accepts_gzip(&headers_with("gzip;q=0, *;q=1")));
        assert!(!accepts_gzip(&headers_with("*;q=0")));
    }
}
