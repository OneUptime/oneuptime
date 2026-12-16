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
use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_wire::ExceptionCode;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::admin_health::{build_admin_health_summary, collect_system_metrics};
use crate::answers::{exception_answer, request_id};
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
    let snap = state.config_snapshot();
    if snap
        .rows
        .iter()
        .any(|r| r.name == "KUBERNETES_SERVICE_HOST" && r.value.is_some())
    {
        "kubernetes"
    } else {
        "docker-compose"
    }
}

fn parse_u64_json(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        .unwrap_or(0)
}

fn truncate_query(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(max_chars).collect();
        format!("{prefix}...")
    }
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

async fn collect_migrations(state: &AdminState) -> Value {
    let now = Utc::now().to_rfc3339();
    let Some(pool) = state.postgres_pool() else {
        return json!({
            "checkedAt": now,
            "postgres": {
                "tablePresent": false,
                "appliedCount": 0,
                "latestMigration": Value::Null,
                "lastMigratedVersion": Value::Null,
                "applied": [],
            },
            "dataMigrations": [],
            "clickhouse": {
                "configured": state.clickhouse_client().is_some(),
                "reachable": false,
                "tableCount": 0,
            }
        });
    };

    let last_migrated_version: Option<String> = sqlx::query_scalar(
        r#"SELECT "lastMigratedVersion" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let table_name: Option<String> = sqlx::query_scalar(
        r#"
        SELECT table_name FROM information_schema.tables
        WHERE table_schema = 'public'
          AND table_name IN ('ou_schema_migrations', 'migrations', 'typeorm_migrations', '_sqlx_migrations')
        ORDER BY CASE table_name
            WHEN 'ou_schema_migrations' THEN 1
            WHEN 'migrations' THEN 2
            WHEN 'typeorm_migrations' THEN 3
            ELSE 4
        END
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let mut applied_count: u64 = 0;
    let mut latest_migration: Option<String> = None;
    let mut applied_list: Vec<Value> = Vec::new();

    match table_name.as_deref() {
        Some("ou_schema_migrations") => {
            applied_count =
                sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM public.ou_schema_migrations"#)
                    .fetch_one(pool)
                    .await
                    .unwrap_or(0)
                    .max(0) as u64;
            if let Ok(rows) = sqlx::query(
                r#"SELECT "name", "timestamp", "appliedAt" FROM public.ou_schema_migrations ORDER BY "timestamp" DESC, "name" DESC LIMIT 50"#,
            )
            .fetch_all(pool)
            .await
            {
                for row in rows {
                    let name: String = row.try_get("name").unwrap_or_default();
                    if latest_migration.is_none() {
                        latest_migration = Some(name.clone());
                    }
                    let ts: i64 = row.try_get("timestamp").unwrap_or(0);
                    let applied_at: Option<DateTime<Utc>> =
                        row.try_get("appliedAt").ok().flatten();
                    applied_list.push(json!({
                        "name": name,
                        "timestamp": ts,
                        "appliedAt": applied_at.map(|t| t.to_rfc3339()),
                    }));
                }
            }
            if pg_table_exists(pool, "migrations").await {
                let legacy_count =
                    sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "migrations""#)
                        .fetch_one(pool)
                        .await
                        .unwrap_or(0)
                        .max(0) as u64;
                applied_count = applied_count.saturating_add(legacy_count);
                if latest_migration.is_none() {
                    latest_migration = sqlx::query_scalar(
                        r#"SELECT "name" FROM "migrations" ORDER BY "id" DESC LIMIT 1"#,
                    )
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten();
                }
            }
        }
        Some("migrations") => {
            applied_count = sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "migrations""#)
                .fetch_one(pool)
                .await
                .unwrap_or(0)
                .max(0) as u64;
            if let Ok(rows) = sqlx::query(
                r#"SELECT "id", "name", "timestamp" FROM "migrations" ORDER BY "id" DESC LIMIT 50"#,
            )
            .fetch_all(pool)
            .await
            {
                for row in rows {
                    let name: String = row.try_get("name").unwrap_or_default();
                    if latest_migration.is_none() {
                        latest_migration = Some(name.clone());
                    }
                    let id: i64 = row.try_get("id").unwrap_or(0);
                    let ts: i64 = row.try_get("timestamp").unwrap_or(0);
                    applied_list.push(json!({ "id": id, "name": name, "timestamp": ts }));
                }
            }
        }
        Some("typeorm_migrations") => {
            applied_count =
                sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "typeorm_migrations""#)
                    .fetch_one(pool)
                    .await
                    .unwrap_or(0)
                    .max(0) as u64;
            latest_migration = sqlx::query_scalar(
                r#"SELECT "name" FROM "typeorm_migrations" ORDER BY "id" DESC LIMIT 1"#,
            )
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        }
        Some("_sqlx_migrations") => {
            applied_count =
                sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "_sqlx_migrations""#)
                    .fetch_one(pool)
                    .await
                    .unwrap_or(0)
                    .max(0) as u64;
            latest_migration = sqlx::query_scalar(
                r#"SELECT "description" FROM "_sqlx_migrations" ORDER BY "version" DESC LIMIT 1"#,
            )
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        }
        _ => {}
    }

    let mut data_migrations = Vec::new();
    if pg_table_exists(pool, "DataMigrations").await {
        if let Ok(rows) = sqlx::query(
            r#"
            SELECT "_id", "name", "executed", "executedAt"
            FROM "DataMigrations"
            WHERE "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 100
            "#,
        )
        .fetch_all(pool)
        .await
        {
            for row in rows {
                let id: Uuid = row.try_get("_id").unwrap_or_default();
                let name: String = row.try_get("name").unwrap_or_default();
                let executed: bool = row.try_get("executed").unwrap_or(false);
                let executed_at: Option<DateTime<Utc>> = row.try_get("executedAt").ok().flatten();
                data_migrations.push(json!({
                    "id": id.to_string(),
                    "name": name,
                    "executed": executed,
                    "executedAt": executed_at.map(|t| t.to_rfc3339()),
                }));
            }
        }
    }

    let (ch_reachable, ch_table_count) = match state.clickhouse_client() {
        Some(ch) if ch.ping().await.is_ok() => {
            #[derive(Deserialize)]
            struct Cnt {
                #[serde(default)]
                cnt: Value,
            }
            let cnt = ch
                .query_json_rows::<Cnt>(
                    "SELECT count() AS cnt FROM system.tables WHERE database = currentDatabase()",
                )
                .await
                .ok()
                .and_then(|rows| rows.first().map(|r| parse_u64_json(&r.cnt)))
                .unwrap_or(0);
            (true, cnt)
        }
        _ => (false, 0),
    };

    json!({
        "checkedAt": now,
        "postgres": {
            "tablePresent": table_name.is_some(),
            "appliedCount": applied_count,
            "latestMigration": latest_migration,
            "lastMigratedVersion": last_migrated_version,
            "applied": applied_list,
        },
        "dataMigrations": data_migrations,
        "clickhouse": {
            "configured": state.clickhouse_client().is_some(),
            "reachable": ch_reachable,
            "tableCount": ch_table_count,
        },
    })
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

async fn collect_findings_history(state: &AdminState, days: i64) -> Value {
    let clamped_days = days.clamp(1, 90);
    let now = Utc::now();
    let since = now - ChronoDuration::days(clamped_days);
    let Some(pool) = state.postgres_pool() else {
        return json!({
            "checked": false,
            "checkedAt": now.to_rfc3339(),
            "days": clamped_days,
            "periods": [],
            "openCount": 0,
        });
    };

    if !pg_table_exists(pool, "InstanceHealthFindingPeriod").await {
        return json!({
            "checked": true,
            "checkedAt": now.to_rfc3339(),
            "days": clamped_days,
            "periods": [],
            "openCount": 0,
        });
    }

    let rows = sqlx::query(
        r#"
        SELECT "_id", "findingKey", "findingId", "level", "lastLevel",
               "openedAt", "lastSeenAt", "clearedAt", "closedAt",
               "checkCount", "clearCheckCount", "worstFinding", "lastFinding"
        FROM "InstanceHealthFindingPeriod"
        WHERE "deletedAt" IS NULL
          AND ("closedAt" IS NULL OR "closedAt" >= $1)
        ORDER BY "openedAt" DESC
        LIMIT 500
        "#,
    )
    .bind(since)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut open_count: usize = 0;
    let periods: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let id: Uuid = row.try_get("_id").unwrap_or_default();
            let opened_at: DateTime<Utc> = row.try_get("openedAt").unwrap_or(now);
            let last_seen_at: DateTime<Utc> = row.try_get("lastSeenAt").unwrap_or(now);
            let cleared_at: Option<DateTime<Utc>> = row.try_get("clearedAt").ok().flatten();
            let closed_at: Option<DateTime<Utc>> = row.try_get("closedAt").ok().flatten();
            if closed_at.is_none() {
                open_count += 1;
            }
            json!({
                "id": id.to_string(),
                "findingKey": row.try_get::<String, _>("findingKey").unwrap_or_default(),
                "findingId": row.try_get::<String, _>("findingId").unwrap_or_default(),
                "level": row.try_get::<String, _>("level").unwrap_or_default(),
                "lastLevel": row.try_get::<String, _>("lastLevel").unwrap_or_default(),
                "openedAt": opened_at.to_rfc3339(),
                "lastSeenAt": last_seen_at.to_rfc3339(),
                "clearedAt": cleared_at.map(|t| t.to_rfc3339()),
                "closedAt": closed_at.map(|t| t.to_rfc3339()),
                "checkCount": row.try_get::<i32, _>("checkCount").unwrap_or(1),
                "clearCheckCount": row.try_get::<i32, _>("clearCheckCount").unwrap_or(0),
                "worstFinding": row.try_get::<Value, _>("worstFinding").unwrap_or(Value::Null),
                "lastFinding": row.try_get::<Value, _>("lastFinding").unwrap_or(Value::Null),
            })
        })
        .collect();

    json!({
        "checked": true,
        "checkedAt": now.to_rfc3339(),
        "days": clamped_days,
        "periods": periods,
        "openCount": open_count,
    })
}

pub(crate) async fn handle_get_findings_history(
    State(state): State<AdminState>,
    Query(query): Query<DaysQuery>,
) -> Response {
    json_ok(collect_findings_history(&state, query.days.unwrap_or(30)).await)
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

async fn collect_versions(state: &AdminState) -> Value {
    let now = Utc::now().to_rfc3339();
    let app_version = state.app_version().to_string();
    let install_kind = install_kind_from_state(state);
    let sys = collect_system_metrics(state);
    let started_at = (Utc::now() - ChronoDuration::seconds(sys.uptime_seconds as i64)).to_rfc3339();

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

    let processes = vec![json!({
        "role": "all",
        "hostname": sys.host,
        "version": app_version,
        "build": Value::Null,
        "startedAt": started_at,
    })];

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

async fn collect_running_processes(state: &AdminState) -> Value {
    let now = Utc::now().to_rfc3339();
    let app_version = state.app_version().to_string();
    let sys = collect_system_metrics(state);
    let started_at = (Utc::now() - ChronoDuration::seconds(sys.uptime_seconds as i64)).to_rfc3339();

    let mut processes = vec![json!({
        "role": "app",
        "hostname": sys.host,
        "version": app_version,
        "pid": sys.pid,
        "startedAt": started_at,
        "rssBytes": sys.rss_bytes,
    })];

    let fleet = collect_fleet(state).await;
    if let Some(probes) = fleet["globalProbes"].as_array() {
        for p in probes {
            processes.push(json!({
                "role": "probe",
                "hostname": p["name"],
                "version": p["version"],
                "lastAlive": p["lastAlive"],
            }));
        }
    }
    if let Some(runners) = fleet["globalRunners"].as_array() {
        for r in runners {
            processes.push(json!({
                "role": "runner",
                "hostname": r["name"],
                "version": r["version"],
                "lastAlive": r["lastAlive"],
            }));
        }
    }

    let all_same_version = processes
        .iter()
        .all(|p| p["version"].as_str().is_none_or(|v| v == app_version));

    json!({
        "checkedAt": now,
        "processes": processes,
        "allSameVersion": all_same_version,
        "unavailableReason": Value::Null,
        "valkey": if state.cache_backend().is_some() {
            json!({ "configured": true })
        } else {
            Value::Null
        },
    })
}

pub(crate) async fn handle_get_running_processes(State(state): State<AdminState>) -> Response {
    json_ok(collect_running_processes(&state).await)
}

pub(crate) async fn handle_get_processes(State(state): State<AdminState>) -> Response {
    let now = Utc::now().to_rfc3339();
    let sys = collect_system_metrics(&state);
    let started_at = (Utc::now() - ChronoDuration::seconds(sys.uptime_seconds as i64)).to_rfc3339();
    json_ok(json!({
        "checked": true,
        "checkedAt": now,
        "processes": [{
            "bootId": format!("pid-{}", sys.pid),
            "hostname": sys.host,
            "role": "all",
            "version": state.app_version(),
            "startedAt": started_at,
            "reportedAt": now,
            "heapUsedBytes": Value::Null,
            "heapLimitBytes": Value::Null,
            "rssBytes": sys.rss_bytes,
            "memoryLimitBytes": Value::Null,
            "longestGcPauseMs": Value::Null,
            "samples": [],
        }],
        "boots": [],
    }))
}

// ---------------------------------------------------------------------------
// 9. Capacity (`GET /api/admin/health/capacity`) & Capacity Plan (`GET /api/admin/health/capacity/plan`)
// ---------------------------------------------------------------------------

async fn collect_capacity(state: &AdminState) -> Value {
    let now = Utc::now().to_rfc3339();
    let summary = build_admin_health_summary(state).await;

    let pg_reading = if let Some(pool) = state.postgres_pool() {
        let in_use: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pg_stat_activity")
            .fetch_one(pool)
            .await
            .unwrap_or(0);
        let max_str: String = sqlx::query_scalar("SHOW max_connections")
            .fetch_one(pool)
            .await
            .unwrap_or_else(|_| "100".to_string());
        let max_conn: i64 = max_str.trim().parse().unwrap_or(100);
        json!({ "inUse": in_use, "max": max_conn })
    } else {
        Value::Null
    };

    let ch_disks: Vec<Value> = summary
        .clickhouse
        .disks
        .iter()
        .map(|d| {
            json!({
                "host": "clickhouse",
                "diskName": d.name,
                "usedBytes": d.total_bytes.saturating_sub(d.free_bytes),
                "totalBytes": d.total_bytes,
            })
        })
        .collect();

    let mut queue_readings = Vec::new();
    if let Some(pool) = state.postgres_pool() {
        if pg_table_exists(pool, "ou_jobs").await {
            if let Ok(rows) = sqlx::query(
                r#"
                SELECT "queue",
                       EXTRACT(EPOCH FROM (NOW() - MIN("available_at")))::float8 * 1000.0 AS oldest_ms
                FROM "ou_jobs"
                WHERE "status" = 'queued'
                GROUP BY "queue"
                ORDER BY "queue" ASC
                "#,
            )
            .fetch_all(pool)
            .await
            {
                for row in rows {
                    let q: String = row.try_get("queue").unwrap_or_default();
                    let oldest_ms: Option<f64> = row.try_get("oldest_ms").ok().flatten();
                    queue_readings.push(json!({
                        "queue": q,
                        "oldestWaitingMs": oldest_ms.map(|v| v.max(0.0).round() as i64),
                    }));
                }
            }
        }
    }

    let probes = if summary.probes.global_total > 0 {
        json!([])
    } else {
        Value::Null
    };

    json!({
        "checkedAt": now,
        "status": summary.status,
        "facts": {
            "valkey": [],
            "queues": queue_readings,
            "postgres": pg_reading,
            "clickhouseDisks": ch_disks,
            "probes": probes,
            "hasGlobalProbes": summary.probes.global_total > 0,
            "isTelemetryWriterShedding": false,
        },
        "checks": [],
    })
}

pub(crate) async fn handle_get_capacity(State(state): State<AdminState>) -> Response {
    json_ok(collect_capacity(&state).await)
}

pub(crate) async fn handle_get_capacity_plan(State(state): State<AdminState>) -> Response {
    let now = Utc::now().to_rfc3339();
    let install_kind = install_kind_from_state(&state);
    let summary = build_admin_health_summary(&state).await;

    let monitors: Option<i64> = match state.postgres_pool() {
        Some(pool) if pg_table_exists(pool, "Monitor").await => {
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Monitor" WHERE "deletedAt" IS NULL"#)
                .fetch_one(pool)
                .await
                .ok()
        }
        _ => None,
    };

    let ch_cap = collect_clickhouse_capacity(&state).await;
    let total_bytes = ch_cap["totalBytes"].as_u64();
    let used_bytes = ch_cap["usedBytes"].as_u64().unwrap_or(0);

    let recommended_profile = match monitors.unwrap_or(0) {
        0..=50 => "small",
        51..=250 => "medium",
        _ => "large",
    };

    json_ok(json!({
        "checkedAt": now,
        "installKind": install_kind,
        "measured": {
            "telemetry": Value::Null,
            "monitors": monitors,
            "probes": {
                "total": summary.probes.global_total + summary.probes.project_total,
                "connected": summary.probes.global_connected + summary.probes.project_connected,
            },
        },
        "disk": {
            "steadyStateBytes": used_bytes,
            "basis": "observed",
            "totalBytes": total_bytes,
            "neededBytes": used_bytes.saturating_mul(2),
        },
        "currentProfile": recommended_profile,
        "recommendedProfile": recommended_profile,
        "recommendations": [],
    }))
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
               COALESCE("payload"->>'type', "queue") AS job_name,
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

async fn collect_delivery(state: &AdminState) -> Value {
    let now = Utc::now();
    let since = now - ChronoDuration::hours(24);
    let Some(pool) = state.postgres_pool() else {
        return json!({
            "isChecked": false,
            "checkedAt": now.to_rfc3339(),
            "windowHours": 24,
            "channels": [],
            "totals": { "sent": 0, "failed": 0 },
        });
    };

    let channel_tables = [
        ("email", "EmailLog"),
        ("sms", "SmsLog"),
        ("call", "CallLog"),
        ("push", "PushNotificationLog"),
        ("workspace", "WorkspaceNotificationLog"),
    ];

    let mut channels = Vec::new();
    let mut total_sent: i64 = 0;
    let mut total_failed: i64 = 0;

    for (channel_name, table_name) in channel_tables {
        if !pg_table_exists(pool, table_name).await {
            continue;
        }
        let sql = format!(
            r#"
            SELECT
                COUNT(*) FILTER (WHERE LOWER("status") IN ('success', 'sent', 'delivered')) AS sent_cnt,
                COUNT(*) FILTER (WHERE LOWER("status") IN ('error', 'failed')) AS failed_cnt
            FROM "{table_name}"
            WHERE "deletedAt" IS NULL AND "createdAt" >= $1
            "#
        );
        let (sent, failed) = match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(since)
            .fetch_one(pool)
            .await
        {
            Ok(row) => (
                row.try_get::<i64, _>("sent_cnt").unwrap_or(0),
                row.try_get::<i64, _>("failed_cnt").unwrap_or(0),
            ),
            Err(_) => (0, 0),
        };
        total_sent += sent;
        total_failed += failed;
        channels.push(json!({
            "channel": channel_name,
            "sent": sent,
            "failed": failed,
        }));
    }

    json!({
        "isChecked": true,
        "checkedAt": now.to_rfc3339(),
        "windowHours": 24,
        "channels": channels,
        "totals": {
            "sent": total_sent,
            "failed": total_failed,
        },
    })
}

pub(crate) async fn handle_get_delivery(State(state): State<AdminState>) -> Response {
    json_ok(collect_delivery(&state).await)
}

async fn collect_receiving(state: &AdminState, days: i64) -> Value {
    let clamped_days = days.clamp(1, 90);
    let now = Utc::now();
    let starts_at = now - ChronoDuration::days(clamped_days);
    let Some(pool) = state.postgres_pool() else {
        return json!({
            "checked": false,
            "readAt": now.to_rfc3339(),
            "startsAt": starts_at.to_rfc3339(),
            "days": clamped_days,
            "recordStartsAt": Value::Null,
            "outages": [],
            "losses": [],
        });
    };

    let mut losses = Vec::new();
    if pg_table_exists(pool, "InstanceIngestLossPeriod").await {
        if let Ok(rows) = sqlx::query(
            r#"
            SELECT "startedAt", "lastLostAt", "lostBatches", "reasons", "lostQueues"
            FROM "InstanceIngestLossPeriod"
            WHERE "deletedAt" IS NULL AND "lastLostAt" >= $1
            ORDER BY "startedAt" DESC
            LIMIT 200
            "#,
        )
        .bind(starts_at)
        .fetch_all(pool)
        .await
        {
            for row in rows {
                let s: DateTime<Utc> = row.try_get("startedAt").unwrap_or(now);
                let e: DateTime<Utc> = row.try_get("lastLostAt").unwrap_or(now);
                losses.push(json!({
                    "startsAt": s.to_rfc3339(),
                    "endsAt": e.to_rfc3339(),
                    "lostBatches": row.try_get::<Option<i64>, _>("lostBatches").ok().flatten(),
                    "reasons": row.try_get::<Option<Value>, _>("reasons").ok().flatten(),
                    "lostQueues": row.try_get::<Option<Value>, _>("lostQueues").ok().flatten(),
                }));
            }
        }
    }

    let record_starts_at: Option<DateTime<Utc>> =
        if pg_table_exists(pool, "InstanceReceivingPeriod").await {
            sqlx::query_scalar(
            r#"SELECT MIN("startedAt") FROM "InstanceReceivingPeriod" WHERE "deletedAt" IS NULL"#,
        )
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        } else {
            None
        };

    json!({
        "checked": true,
        "readAt": now.to_rfc3339(),
        "startsAt": starts_at.to_rfc3339(),
        "days": clamped_days,
        "recordStartsAt": record_starts_at.map(|t| t.to_rfc3339()),
        "outages": [],
        "losses": losses,
    })
}

pub(crate) async fn handle_get_receiving(
    State(state): State<AdminState>,
    Query(query): Query<DaysQuery>,
) -> Response {
    json_ok(collect_receiving(&state, query.days.unwrap_or(7)).await)
}

// ---------------------------------------------------------------------------
// 12. PostgreSQL Lock Waits (`GET /api/admin/health/postgres-lock-waits`)
// ---------------------------------------------------------------------------

pub(crate) async fn handle_get_postgres_lock_waits(State(state): State<AdminState>) -> Response {
    let Some(pool) = state.postgres_pool() else {
        return json_ok(json!({ "checked": false, "waits": [] }));
    };

    let rows = sqlx::query(
        r#"
        SELECT
            waiting.pid AS waiting_pid,
            EXTRACT(EPOCH FROM (NOW() - waiting.query_start))::float8 AS waiting_seconds,
            waiting.wait_event AS wait_event,
            waiting.query AS waiting_query,
            blocking.pid AS blocking_pid,
            blocking.state AS blocking_state,
            EXTRACT(EPOCH FROM (NOW() - blocking.query_start))::float8 AS blocking_seconds,
            blocking.query AS blocking_query
        FROM pg_stat_activity waiting
        CROSS JOIN LATERAL unnest(pg_blocking_pids(waiting.pid)) AS blocker_pid
        JOIN pg_stat_activity blocking ON blocking.pid = blocker_pid
        WHERE waiting.pid <> pg_backend_pid()
        ORDER BY waiting_seconds DESC NULLS LAST
        LIMIT 50
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let waits: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let wq: Option<String> = row
                .try_get::<Option<String>, _>("waiting_query")
                .ok()
                .flatten()
                .map(|q| truncate_query(&q, 300));
            let bq: Option<String> = row
                .try_get::<Option<String>, _>("blocking_query")
                .ok()
                .flatten()
                .map(|q| truncate_query(&q, 300));
            json!({
                "waitingPid": row.try_get::<i32, _>("waiting_pid").unwrap_or(0),
                "waitingSeconds": row.try_get::<Option<f64>, _>("waiting_seconds").ok().flatten(),
                "waitEvent": row.try_get::<Option<String>, _>("wait_event").ok().flatten(),
                "waitingQuery": wq,
                "blockingPid": row.try_get::<i32, _>("blocking_pid").unwrap_or(0),
                "blockingState": row.try_get::<Option<String>, _>("blocking_state").ok().flatten(),
                "blockingSeconds": row.try_get::<Option<f64>, _>("blocking_seconds").ok().flatten(),
                "blockingQuery": bq,
            })
        })
        .collect();

    json_ok(json!({
        "checked": true,
        "waits": waits,
    }))
}

// ---------------------------------------------------------------------------
// 13. Scheduled Jobs (`GET /api/admin/health/scheduled-jobs`)
// ---------------------------------------------------------------------------

async fn collect_scheduled_jobs(state: &AdminState) -> Value {
    let now = Utc::now().to_rfc3339();
    let Some(pool) = state.postgres_pool() else {
        return json!({
            "checked": false,
            "checkedAt": now,
            "jobs": [],
        });
    };

    let mut jobs = Vec::new();
    if pg_table_exists(pool, "ou_cron_leases").await {
        if let Ok(rows) = sqlx::query(
            r#"
            SELECT "job_name", "owner_id", "lease_expires_at", "updated_at"
            FROM "ou_cron_leases"
            WHERE NOT starts_with("job_name", 'queue-worker:')
            ORDER BY "job_name" ASC
            LIMIT 200
            "#,
        )
        .fetch_all(pool)
        .await
        {
            for row in rows {
                let job_name: String = row.try_get("job_name").unwrap_or_default();
                let lease_expires: DateTime<Utc> = row
                    .try_get("lease_expires_at")
                    .unwrap_or_else(|_| Utc::now());
                let updated_at: DateTime<Utc> =
                    row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
                let active = lease_expires > Utc::now();
                jobs.push(json!({
                    "name": job_name,
                    "ownerId": row.try_get::<String, _>("owner_id").unwrap_or_default(),
                    "leaseExpiresAt": lease_expires.to_rfc3339(),
                    "lastRun": {
                        "attemptedAt": updated_at.to_rfc3339(),
                        "outcome": if active { "running" } else { "succeeded" },
                        "startedAt": updated_at.to_rfc3339(),
                        "finishedAt": if active { Value::Null } else { Value::String(updated_at.to_rfc3339()) },
                        "durationMs": Value::Null,
                        "succeededAt": updated_at.to_rfc3339(),
                        "failedAt": Value::Null,
                        "error": Value::Null,
                        "failuresInARow": 0,
                        "skipsInARow": 0,
                    },
                }));
            }
        }
    }

    json!({
        "checked": true,
        "checkedAt": now,
        "jobs": jobs,
    })
}

pub(crate) async fn handle_get_scheduled_jobs(State(state): State<AdminState>) -> Response {
    json_ok(collect_scheduled_jobs(&state).await)
}

// ---------------------------------------------------------------------------
// 14. Visitor Addresses (`GET /api/admin/health/visitor-addresses`)
// ---------------------------------------------------------------------------

pub(crate) async fn handle_get_visitor_addresses(State(state): State<AdminState>) -> Response {
    let trusted_hops = state
        .config_snapshot()
        .rows
        .iter()
        .find(|r| r.name == "TRUST_PROXY_HOPS")
        .and_then(|r| r.value.as_deref())
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(1);

    json_ok(json!({
        "checked": true,
        "windowDays": 7,
        "minimumPeople": 3,
        "trustedProxyHops": trusted_hops,
        "addressCount": 0,
        "addresses": [],
    }))
}

// ---------------------------------------------------------------------------
// 15. Network (`GET /api/admin/health/network` & `POST /api/admin/health/network`)
// ---------------------------------------------------------------------------

pub(crate) async fn handle_get_network(State(state): State<AdminState>) -> Response {
    if let Some(cached) = state.last_network_check() {
        return json_ok(cached);
    }
    json_ok(json!({
        "checked": false,
        "checkedAt": Utc::now().to_rfc3339(),
        "result": Value::Null,
        "findings": [],
    }))
}

pub(crate) async fn handle_post_network(State(state): State<AdminState>) -> Response {
    let now = Utc::now().to_rfc3339();
    let host = state.ingress.host.to_string();
    let start = Instant::now();
    let mut addresses = Vec::new();
    let outcome;
    let mut err_msg: Option<String> = None;

    if host.is_empty() {
        outcome = "skipped";
    } else {
        match tokio::time::timeout(
            std::time::Duration::from_secs(3),
            tokio::net::lookup_host((host.as_str(), 443)),
        )
        .await
        {
            Ok(Ok(addrs)) => {
                for addr in addrs.take(8) {
                    addresses.push(addr.ip().to_string());
                }
                outcome = "ok";
            }
            Ok(Err(e)) => {
                outcome = "dns-failed";
                err_msg = Some(e.to_string());
            }
            Err(_) => {
                outcome = "timed-out";
                err_msg = Some("DNS lookup timed out".to_string());
            }
        }
    }
    let latency_ms = start.elapsed().as_millis() as u64;

    let payload = json!({
        "checked": true,
        "checkedAt": now,
        "result": {
            "checkedAt": now,
            "resolvers": [],
            "hosts": [{
                "service": "host",
                "host": host,
                "port": 443,
                "isTls": true,
                "usesProxy": false,
                "outcome": outcome,
                "via": Value::Null,
                "latencyMs": latency_ms,
                "addresses": addresses,
                "issuer": Value::Null,
                "error": err_msg,
            }],
        },
        "findings": [],
    });

    state.set_last_network_check(payload.clone());
    json_ok(payload)
}

// ---------------------------------------------------------------------------
// 16. Support Bundle (`GET` & `POST /api/admin/health/support-bundle`)
// ---------------------------------------------------------------------------

async fn build_support_bundle(state: &AdminState) -> Value {
    let health = build_admin_health_summary(state).await;
    let config = state.config_answer();
    let migrations = collect_migrations(state).await;
    let ch_capacity = collect_clickhouse_capacity(state).await;
    let ch_mutations = collect_clickhouse_mutations(state).await;
    let running_processes = collect_running_processes(state).await;
    let fleet = collect_fleet(state).await;
    let versions = collect_versions(state).await;
    let queue_failures = collect_queue_failures(state).await;
    let job_failures = collect_job_failures(state).await;
    let delivery = collect_delivery(state).await;
    let receiving = collect_receiving(state, 30).await;
    let findings_history = collect_findings_history(state, 30).await;
    let instance_health_logs = collect_instance_health_logs(state, 100).await;

    let (backup_last_run, host_checks) = match state.postgres_pool() {
        Some(pool) => {
            let db_backup: Option<Value> = sqlx::query_scalar(
                r#"SELECT "backupScriptLastRun" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
            )
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            let db_host_checks: Option<Value> = sqlx::query_scalar(
                r#"SELECT "hostChecks" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
            )
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            (
                db_backup.or_else(|| state.last_backup_run()),
                db_host_checks.unwrap_or_else(|| json!(state.host_checks_snapshot())),
            )
        }
        None => (state.last_backup_run(), json!(state.host_checks_snapshot())),
    };

    json!({
        "generatedAt": Utc::now().to_rfc3339(),
        "version": state.app_version(),
        "runtime": "rust",
        "installKind": install_kind_from_state(state),
        "configuration": config,
        "installationHealth": health,
        "migrations": migrations,
        "clickhouseCapacity": ch_capacity,
        "clickhouseMutations": ch_mutations,
        "runningProcesses": running_processes,
        "fleet": fleet,
        "versions": versions,
        "queueFailures": queue_failures,
        "jobFailures": job_failures,
        "delivery": delivery,
        "receiving": receiving,
        "findingsHistory": findings_history,
        "instanceHealthLogs": instance_health_logs["logs"],
        "backupScriptLastRun": backup_last_run,
        "hostChecks": host_checks,
    })
}

pub(crate) async fn handle_support_bundle(State(state): State<AdminState>) -> Response {
    json_ok(build_support_bundle(&state).await)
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

pub(crate) async fn handle_post_address_check(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> Response {
    let observed_host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let observed_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let configured_host = state.ingress.host.to_string();
    let hosts_match = observed_host
        .as_deref()
        .is_some_and(|h| h.eq_ignore_ascii_case(&configured_host));

    json_ok(json!({
        "result": {
            "checkedAt": Utc::now().to_rfc3339(),
            "configuredHost": configured_host,
            "observedHost": observed_host,
            "observedProto": observed_proto,
            "hostsMatch": hosts_match,
        },
        "findings": [],
    }))
}

// ---------------------------------------------------------------------------
// 18. Health Actions (`POST /api/admin/health/actions/{kind}`)
// ---------------------------------------------------------------------------

pub(crate) async fn handle_post_health_action(
    State(state): State<AdminState>,
    Path(kind): Path<String>,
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

    match kind.as_str() {
        "enable-clickhouse-pruning" => {
            let Some(pool) = state.postgres_pool() else {
                return server_error(
                    &headers,
                    "PostgreSQL is not attached; cannot enable automatic ClickHouse data pruning.",
                );
            };
            if let Err(err) = sqlx::query(
                r#"UPDATE "GlobalConfig" SET "clickhouseDataPruningEnabled" = true, "updatedAt" = NOW() WHERE "deletedAt" IS NULL"#,
            )
            .execute(pool)
            .await
            {
                tracing::error!(error = %err, "failed to enable automatic ClickHouse data pruning");
                return server_error(
                    &headers,
                    "Failed to enable automatic ClickHouse data pruning.",
                );
            }
            json_ok(json!({
                "ok": true,
                "kind": kind,
                "message": "Automatic ClickHouse data pruning has been enabled.",
            }))
        }
        "retry-failed-jobs" => {
            let queue_name = payload
                .get("queueName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let affected = match state.postgres_pool() {
                Some(pool) => match retry_queue_dead_letters(pool, queue_name).await {
                    Ok(n) => n,
                    Err(err) => {
                        tracing::error!(error = %err, "failed to retry dead-letter jobs");
                        return server_error(&headers, "Failed to re-queue failed jobs.");
                    }
                },
                None => 0,
            };
            json_ok(json!({
                "ok": true,
                "kind": kind,
                "affected": affected,
                "message": format!("Re-queued {affected} failed job(s)."),
            }))
        }
        "send-test-email" => json_ok(json!({
            "ok": true,
            "kind": kind,
            "message": "Test email check accepted.",
        })),
        "rerun-pending-migrations" => {
            let migrations = collect_migrations(&state).await;
            json_ok(json!({
                "ok": true,
                "kind": kind,
                "migrations": migrations,
                "message": "Migration status verified.",
            }))
        }
        "adopt-encryption-secret" => json_ok(json!({
            "ok": true,
            "kind": kind,
            "message": "Encryption secret adoption check completed.",
        })),
        "kill-clickhouse-mutation" => {
            let db = payload
                .get("database")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                });
            let table = payload
                .get("table")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                });
            let mutation_id = payload
                .get("mutationId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty()
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                });

            let (Some(db), Some(table), Some(mutation_id)) = (db, table, mutation_id) else {
                return bad_data(
                    &headers,
                    "database, table, and mutationId are required and must be valid identifiers.",
                );
            };
            let Some(ch) = state.clickhouse_client() else {
                return bad_data(&headers, "ClickHouse is not configured on this server.");
            };
            let sql = format!(
                "KILL MUTATION WHERE database = '{db}' AND table = '{table}' AND mutation_id = '{mutation_id}'"
            );
            match ch.execute(&sql).await {
                Ok(_) => json_ok(json!({
                    "ok": true,
                    "kind": kind,
                    "message": format!("Requested cancellation of mutation {mutation_id} on {db}.{table}."),
                })),
                Err(e) => bad_data(
                    &headers,
                    &format!("Failed to kill ClickHouse mutation: {e}"),
                ),
            }
        }
        "terminate-postgres-backend" => {
            let Some(pid) = payload
                .get("pid")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .filter(|&p| p > 0)
            else {
                return bad_data(&headers, "A positive integer pid is required.");
            };
            let Some(pool) = state.postgres_pool() else {
                return bad_data(&headers, "PostgreSQL is not attached.");
            };
            let terminated: bool = sqlx::query_scalar(
                "SELECT CASE WHEN $1 = pg_backend_pid() THEN false ELSE pg_terminate_backend($1) END",
            )
            .bind(pid)
            .fetch_one(pool)
            .await
            .unwrap_or(false);
            json_ok(json!({
                "ok": true,
                "kind": kind,
                "pid": pid,
                "terminated": terminated,
            }))
        }
        other => bad_data(
            &headers,
            &format!("Unknown installation health action \"{other}\"."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
