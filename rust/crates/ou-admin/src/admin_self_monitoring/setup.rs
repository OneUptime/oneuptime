//! Provisioning and lifecycle for Admin Dashboard > Settings > Monitor This OneUptime
//! (#12833, matching Node's `SelfMonitoringSetup.ts` & `SelfMonitoringAlertRules.ts`).

use std::time::{Duration, Instant};

use chrono::Utc;
use ou_cache::{DistributedLock, LockLease, ValkeyCacheBackend};
use ou_crypto::{encrypt, legacy_hash_bare};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::instance_health_log::InstanceHealthLogEntry;
use crate::AdminState;

use super::{parse_stored_settings, StoredSelfMonitoringSettings};

/// Project name created for self-monitoring (`SELF_MONITORING_PROJECT_NAME`).
pub const SELF_MONITORING_PROJECT_NAME: &str = "OneUptime (this instance)";
/// Ingestion key name created for self-monitoring (`SELF_MONITORING_INGESTION_KEY_NAME`).
pub const SELF_MONITORING_INGESTION_KEY_NAME: &str = "OneUptime (this instance)";
/// Dashboard name created for self-monitoring (`SELF_MONITORING_DASHBOARD_NAME`).
pub const SELF_MONITORING_DASHBOARD_NAME: &str = "OneUptime";
/// Refusal message when enabling self-monitoring on OneUptime Cloud (`SELF_MONITORING_ON_CLOUD_MESSAGE`).
pub const SELF_MONITORING_ON_CLOUD_MESSAGE: &str =
    "Monitor This OneUptime is for a self-hosted OneUptime: OneUptime Cloud is watched by its own team.";
/// Refusal message when another master admin holds the setup lock (`SELF_MONITORING_BUSY_MESSAGE`).
pub const SELF_MONITORING_BUSY_MESSAGE: &str =
    "Monitor This OneUptime is being turned on or off by another master admin right now. Try again in a minute.";

/// Distributed lock key in Valkey (`self-monitoring:setup`).
pub const SELF_MONITORING_LOCK_KEY: &str = "self-monitoring:setup";
const LOCK_TTL: Duration = Duration::from_secs(120);
const LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(75);

/// Audit sentence templates matching Node's `SELF_MONITORING_AUDIT_WORDS`.
const AUDIT_TURNED_ON_TEMPLATE: &str = "Master admin {{userId}} turned on Monitor This OneUptime: OneUptime's own services send their metrics, traces and logs (INFO and above) to project {{projectId}} within a minute.";
const AUDIT_TURNED_OFF_TEMPLATE: &str = "Master admin {{userId}} turned off Monitor This OneUptime: OneUptime's own services stop sending their telemetry within a minute. Its project, dashboard and monitors are kept.";

#[derive(Debug)]
pub(super) enum SelfMonitoringError {
    BadData(String),
    Internal(String),
}

struct StarterAlertRule {
    name: &'static str,
    summary: &'static str,
    description: &'static str,
    promql: &'static str,
    filter_type: &'static str,
    threshold: f64,
    rolling_time: &'static str,
    is_critical: bool,
}

/// The 6 starter alert rules matching Node's `SELF_MONITORING_ALERT_RULES`.
const STARTER_ALERT_RULES: &[StarterAlertRule] = &[
    StarterAlertRule {
        name: "OneUptimeCriticalJobFailing",
        summary: "A job that on-call paging depends on keeps failing.",
        description: "A job on the WorkerCritical queue failed or timed out 3 or more times in 15 minutes. Pages and incidents it handles may not go out.",
        promql: "sum by (namespace, messaging_operation_name) (increase(worker_job_count_total{messaging_destination_name=\"WorkerCritical\", outcome=~\"failure|timeout\"}[15m]))",
        filter_type: "Greater Than Or Equal To",
        threshold: 3.0,
        rolling_time: "Past 5 Minutes",
        is_critical: true,
    },
    StarterAlertRule {
        name: "OneUptimeCronFailing",
        summary: "A scheduled job keeps failing.",
        description: "A scheduled job failed 3 or more times in 15 minutes. Check that workload's logs.",
        promql: "sum by (namespace, job, cron_job) (increase(oneuptime_cron_run_count_total{outcome=\"error\"}[15m]))",
        filter_type: "Greater Than Or Equal To",
        threshold: 3.0,
        rolling_time: "Past 5 Minutes",
        is_critical: false,
    },
    StarterAlertRule {
        name: "OneUptimeQueueBacklogGrowing",
        summary: "A queue's backlog keeps growing.",
        description: "A background queue holds more than 1000 waiting jobs and grew over the last 30 minutes.",
        promql: "max by (namespace, messaging_destination_name) (queue_size{state=\"waiting\"})",
        filter_type: "Greater Than",
        threshold: 1000.0,
        rolling_time: "Past 15 Minutes",
        is_critical: false,
    },
    StarterAlertRule {
        name: "OneUptimeEventLoopLagHigh",
        summary: "A OneUptime process is too busy to answer in time.",
        description: "The event loop p99 lag exceeded 500 ms for 10 minutes.",
        promql: "max by (namespace, job, pod) (process_runtime_nodejs_eventloop_lag{quantile=\"p99\"})",
        filter_type: "Greater Than",
        threshold: 500.0,
        rolling_time: "Past 10 Minutes",
        is_critical: false,
    },
    StarterAlertRule {
        name: "OneUptimeDatabaseConnectionsWaiting",
        summary: "Queries wait for a database connection.",
        description: "Queries have been waiting for a PostgreSQL connection for 10 minutes.",
        promql: "max by (namespace, job, pod, db_pool_role) (db_client_connection_count{state=\"pending\"})",
        filter_type: "Greater Than",
        threshold: 0.0,
        rolling_time: "Past 10 Minutes",
        is_critical: false,
    },
    StarterAlertRule {
        name: "OneUptimeServerErrors",
        summary: "OneUptime answers many requests with a server error.",
        description: "More than 5% of HTTP requests returned 5xx errors over the last 5 minutes.",
        promql: "sum by (namespace, job) (rate(http_server_request_count_total{status_class=\"5xx\"}[5m])) / sum by (namespace, job) (rate(http_server_request_count_total[5m]))",
        filter_type: "Greater Than",
        threshold: 0.05,
        rolling_time: "Past 10 Minutes",
        is_critical: false,
    },
];

struct HeldSetupLock<'a> {
    valkey: &'a ValkeyCacheBackend,
    lease: LockLease,
}

async fn acquire_setup_lock(
    state: &AdminState,
    timeout: Duration,
) -> Result<Option<HeldSetupLock<'_>>, SelfMonitoringError> {
    let Some(valkey) = state.cache_backend().and_then(|c| c.as_valkey()) else {
        return Ok(None);
    };
    let deadline = Instant::now() + timeout;
    loop {
        match valkey.acquire(SELF_MONITORING_LOCK_KEY, LOCK_TTL).await {
            Ok(Some(lease)) => return Ok(Some(HeldSetupLock { valkey, lease })),
            Ok(None) => {
                if Instant::now() >= deadline {
                    return Err(SelfMonitoringError::BadData(
                        SELF_MONITORING_BUSY_MESSAGE.to_string(),
                    ));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                tokio::time::sleep(LOCK_RETRY_INTERVAL.min(remaining)).await;
            }
            Err(err) => {
                // Valkey unreachable: proceed without lock rather than blocking setup (matching Node).
                tracing::warn!(
                    error = %err,
                    "Monitor This OneUptime: could not acquire setup lock, proceeding without it."
                );
                return Ok(None);
            }
        }
    }
}

async fn release_setup_lock(lock: Option<HeldSetupLock<'_>>) {
    if let Some(held) = lock {
        if let Err(err) = held.valkey.release(&held.lease).await {
            tracing::debug!(error = %err, "failed to release self-monitoring setup lock");
        }
    }
}

fn settings_to_json(settings: &StoredSelfMonitoringSettings) -> Value {
    json!({
        "enabled": settings.enabled,
        "projectId": settings.project_id.map(|id| id.to_string()),
        "telemetryIngestionKeyId": settings.telemetry_ingestion_key_id.map(|id| id.to_string()),
        "dashboardId": settings.dashboard_id.map(|id| id.to_string()),
        "monitorIds": settings.monitor_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "changedAt": settings.changed_at,
        "changedByUserId": settings.changed_by_user_id.map(|id| id.to_string()),
    })
}

async fn read_stored_settings(pool: &PgPool) -> Result<StoredSelfMonitoringSettings, sqlx::Error> {
    let raw: Option<Value> = sqlx::query_scalar(
        r#"
        SELECT "selfMonitoring"
        FROM "GlobalConfig"
        WHERE "deletedAt" IS NULL
        ORDER BY "createdAt" ASC
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await?
    .flatten();
    Ok(parse_stored_settings(raw))
}

async fn write_stored_settings(
    pool: &PgPool,
    settings: &StoredSelfMonitoringSettings,
) -> Result<(), sqlx::Error> {
    let existing_id: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT "_id"
        FROM "GlobalConfig"
        WHERE "deletedAt" IS NULL
        ORDER BY "createdAt" ASC
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await?;

    let payload = settings_to_json(settings);
    if let Some(config_id) = existing_id {
        sqlx::query(
            r#"
            UPDATE "GlobalConfig"
            SET "selfMonitoring" = $2,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "_id" = $1
            "#,
        )
        .bind(config_id)
        .bind(&payload)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            r#"
            INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version", "selfMonitoring")
            VALUES ($1, NOW(), NOW(), 1, $2)
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(&payload)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn unique_slug(prefix: &str, id: Uuid) -> String {
    let suffix = &id.simple().to_string()[..8];
    let base: String = prefix
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = base.trim_matches('-');
    let max_base = 88;
    let clipped: String = trimmed.chars().take(max_base).collect();
    format!("{clipped}-{suffix}")
}

async fn pick_numbered_name(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    base_name: &str,
) -> String {
    let sql: &'static str = match table {
        "TelemetryIngestionKey" => {
            r#"SELECT "name" FROM "TelemetryIngestionKey" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
        }
        "Monitor" => {
            r#"SELECT "name" FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
        }
        _ => return base_name.to_string(),
    };
    let existing: Vec<String> = sqlx::query_scalar(sql)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    if !existing
        .iter()
        .any(|name| name.eq_ignore_ascii_case(base_name))
    {
        return base_name.to_string();
    }
    for n in 2..=100 {
        let candidate = format!("{base_name} ({n})");
        if !existing
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&candidate))
        {
            return candidate;
        }
    }
    format!(
        "{base_name} ({})",
        &Uuid::new_v4().simple().to_string()[..6]
    )
}

async fn create_self_monitoring_project(
    pool: &PgPool,
    user_id: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let project_id = Uuid::new_v4();
    let slug = unique_slug(SELF_MONITORING_PROJECT_NAME, project_id);

    sqlx::query(
        r#"
        INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "createdByUserId")
        VALUES ($1, NOW(), NOW(), 1, $2, $3, $4)
        "#,
    )
    .bind(project_id)
    .bind(SELF_MONITORING_PROJECT_NAME)
    .bind(&slug)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    // Owner team + ProjectOwner permission + calling master admin membership.
    let owners_team_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "Team" (
            "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
            "isPermissionsEditable", "isTeamEditable", "isTeamDeleteable",
            "shouldHaveAtLeastOneMember", "createdByUserId"
        )
        VALUES ($1, NOW(), NOW(), 1, $2, 'Owners', $3, false, false, false, true, $4)
        "#,
    )
    .bind(owners_team_id)
    .bind(project_id)
    .bind(unique_slug("owners", owners_team_id))
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO "TeamPermission" (
            "_id", "createdAt", "updatedAt", "version", "projectId", "teamId",
            "permission", "isBlockPermission", "createdByUserId"
        )
        VALUES ($1, NOW(), NOW(), 1, $2, $3, 'ProjectOwner', false, $4)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(owners_team_id)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    if let Some(uid) = user_id {
        sqlx::query(
            r#"
            INSERT INTO "TeamMember" (
                "_id", "createdAt", "updatedAt", "version", "projectId", "teamId",
                "userId", "hasAcceptedInvitation", "invitationAcceptedAt", "createdByUserId"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, true, NOW(), $4)
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(owners_team_id)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
    }

    // Default MonitorStatus rows (Operational, Degraded, Offline).
    for (name, color, priority, is_op, is_off) in [
        ("Operational", "#22c55e", 1i32, true, false),
        ("Degraded", "#eab308", 2i32, false, false),
        ("Offline", "#ef4444", 3i32, false, true),
    ] {
        let status_id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO "MonitorStatus" (
                "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
                "color", "priority", "isOperationalState", "isOfflineState", "isArchived", "createdByUserId"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $8, false, $9)
            "#,
        )
        .bind(status_id)
        .bind(project_id)
        .bind(name)
        .bind(unique_slug(name, status_id))
        .bind(color)
        .bind(priority)
        .bind(is_op)
        .bind(is_off)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    }

    // Default AlertSeverity rows.
    for (name, color, order) in [
        ("Critical", "#ef4444", 1i16),
        ("Warning", "#f59e0b", 2i16),
        ("Info", "#3b82f6", 3i16),
    ] {
        let sev_id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO "AlertSeverity" (
                "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
                "color", "order", "isArchived", "createdByUserId"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, false, $7)
            "#,
        )
        .bind(sev_id)
        .bind(project_id)
        .bind(name)
        .bind(unique_slug(name, sev_id))
        .bind(color)
        .bind(order)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    }

    // Default IncidentSeverity rows.
    for (name, color, order) in [
        ("Critical", "#ef4444", 1i16),
        ("Major", "#f97316", 2i16),
        ("Minor", "#eab308", 3i16),
    ] {
        let sev_id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO "IncidentSeverity" (
                "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
                "color", "order", "isArchived", "createdByUserId"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, false, $7)
            "#,
        )
        .bind(sev_id)
        .bind(project_id)
        .bind(name)
        .bind(unique_slug(name, sev_id))
        .bind(color)
        .bind(order)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(project_id)
}

async fn is_ingestion_key_usable(pool: &PgPool, project_id: Uuid, key_id: Uuid) -> bool {
    let row = sqlx::query(
        r#"
        SELECT "isEnabled", "expiresAt"
        FROM "TelemetryIngestionKey"
        WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
        "#,
    )
    .bind(key_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(row) = row else {
        return false;
    };
    let is_enabled: bool = row.try_get("isEnabled").unwrap_or(false);
    let expires: Option<chrono::DateTime<Utc>> = row.try_get("expiresAt").ok().flatten();
    is_enabled && expires.is_none_or(|exp| exp > Utc::now())
}

async fn create_ingestion_key(
    pool: &PgPool,
    state: &AdminState,
    project_id: Uuid,
    user_id: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    let key_id = Uuid::new_v4();
    let name = pick_numbered_name(
        pool,
        "TelemetryIngestionKey",
        project_id,
        SELF_MONITORING_INGESTION_KEY_NAME,
    )
    .await;
    let raw_secret = Uuid::new_v4().to_string();
    let enc_secret = state.encryption_secrets().current();
    let stored_secret = if enc_secret.is_empty() {
        raw_secret.clone()
    } else {
        encrypt(&raw_secret, enc_secret)
    };
    let secret_hash = legacy_hash_bare(&raw_secret.trim().to_ascii_lowercase(), enc_secret);

    sqlx::query(
        r#"
        INSERT INTO "TelemetryIngestionKey" (
            "_id", "createdAt", "updatedAt", "version", "projectId", "name",
            "description", "keyType", "secretKey", "secretKeyHash", "isEnabled", "createdByUserId"
        )
        VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, 'Server', $5, $6, true, $7)
        "#,
    )
    .bind(key_id)
    .bind(project_id)
    .bind(&name)
    .bind("The key OneUptime's own services send their metrics, traces and logs with (Admin Dashboard > Settings > Monitor This OneUptime). Turn that off before you delete it.")
    .bind(&stored_secret)
    .bind(&secret_hash)
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(key_id)
}

/// Builds the OneUptime self-monitoring dashboard configuration
/// (`DashboardTemplates.ts::createOneUptimeDashboardConfig`).
fn build_oneuptime_dashboard_view_config() -> Value {
    let text_tile = |text: &str, top: u32| {
        json!({
            "componentType": "Text",
            "componentId": Uuid::new_v4().to_string(),
            "topInDashboardUnits": top,
            "leftInDashboardUnits": 0,
            "widthInDashboardUnits": 12,
            "heightInDashboardUnits": 1,
            "minHeightInDashboardUnits": 1,
            "minWidthInDashboardUnits": 1,
            "arguments": { "text": text, "isBold": true },
        })
    };
    let value_tile = |title: &str, left: u32, metric: &str, agg: &str, attrs: Value| {
        json!({
            "componentType": "Value",
            "componentId": Uuid::new_v4().to_string(),
            "topInDashboardUnits": 1,
            "leftInDashboardUnits": left,
            "widthInDashboardUnits": 3,
            "heightInDashboardUnits": 2,
            "minHeightInDashboardUnits": 1,
            "minWidthInDashboardUnits": 2,
            "arguments": {
                "title": title,
                "metricQueryConfig": {
                    "metricAliasData": { "metricVariable": "a", "title": title },
                    "metricQueryData": {
                        "filterData": {
                            "metricName": metric,
                            "aggegationType": agg,
                            "attributes": attrs,
                        }
                    }
                }
            },
        })
    };
    let chart_tile = |title: &str,
                      chart_type: &str,
                      top: u32,
                      left: u32,
                      metric: &str,
                      agg: &str,
                      group_by: &[&str]| {
        json!({
            "componentType": "Chart",
            "componentId": Uuid::new_v4().to_string(),
            "topInDashboardUnits": top,
            "leftInDashboardUnits": left,
            "widthInDashboardUnits": 6,
            "heightInDashboardUnits": 3,
            "minHeightInDashboardUnits": 2,
            "minWidthInDashboardUnits": 3,
            "arguments": {
                "chartTitle": title,
                "chartType": chart_type,
                "metricQueryConfig": {
                    "metricAliasData": { "metricVariable": "a", "title": title },
                    "metricQueryData": {
                        "filterData": {
                            "metricName": metric,
                            "aggegationType": agg,
                            "attributes": {},
                        },
                        "groupByAttributeKeys": group_by,
                    }
                }
            },
        })
    };

    json!({
        "_type": "DashboardViewConfig",
        "components": [
            text_tile("OneUptime Dashboard", 0),
            value_tile("Requests", 0, "http_server_request_count_total", "Sum", json!({})),
            value_tile("Server Errors", 3, "http_server_request_count_total", "Sum", json!({ "status_class": "5xx" })),
            value_tile("Jobs Waiting", 6, "queue_size", "Max", json!({ "state": "waiting" })),
            value_tile("Event Loop Lag (p99)", 9, "process_runtime_nodejs_eventloop_lag", "Max", json!({ "quantile": "p99" })),
            text_tile("Requests", 3),
            chart_tile("Requests by Route", "Bar", 4, 0, "http_server_request_count_total", "Sum", &["http.route"]),
            chart_tile("Request Duration (p95) by Route", "Line", 4, 6, "http_server_request_duration_seconds", "P95", &["http.route"]),
            text_tile("Queues and Jobs", 7),
            chart_tile("Queue Size (Waiting)", "Line", 8, 0, "queue_size", "Max", &["messaging_destination_name"]),
            chart_tile("Worker Job Failures", "Bar", 8, 6, "worker_job_count_total", "Sum", &["messaging_destination_name", "messaging_operation_name"]),
        ],
        "heightInDashboardUnits": 12,
        "refreshInterval": "5m",
    })
}

async fn create_dashboard(pool: &PgPool, project_id: Uuid, user_id: Option<Uuid>) -> Option<Uuid> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"
        SELECT "_id"
        FROM "Dashboard"
        WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
        LIMIT 1
        "#,
    )
    .bind(project_id)
    .bind(SELF_MONITORING_DASHBOARD_NAME)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    if let Some(id) = existing {
        return Some(id);
    }

    let dashboard_id = Uuid::new_v4();
    let config = build_oneuptime_dashboard_view_config();
    match sqlx::query(
        r#"
        INSERT INTO "Dashboard" (
            "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
            "description", "dashboardViewConfig", "isArchived", "createdByUserId"
        )
        VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, false, $7)
        "#,
    )
    .bind(dashboard_id)
    .bind(project_id)
    .bind(SELF_MONITORING_DASHBOARD_NAME)
    .bind(unique_slug(SELF_MONITORING_DASHBOARD_NAME, dashboard_id))
    .bind("OneUptime's own requests, queues, databases, telemetry ingestion and processes, as it sends them to this project.")
    .bind(&config)
    .bind(user_id)
    .execute(pool)
    .await
    {
        Ok(_) => Some(dashboard_id),
        Err(err) => {
            tracing::warn!(
                error = %err,
                project_id = %project_id,
                "Monitor This OneUptime: could not create dashboard."
            );
            None
        }
    }
}

struct AlertSeeds {
    operational_status_id: Uuid,
    degraded_status_id: Uuid,
    critical_alert_severity_id: Option<Uuid>,
    warning_alert_severity_id: Option<Uuid>,
}

async fn read_alert_seeds(pool: &PgPool, project_id: Uuid) -> Option<AlertSeeds> {
    let statuses = sqlx::query(
        r#"
        SELECT "_id", "isOperationalState", "isOfflineState"
        FROM "MonitorStatus"
        WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", false) = false
        ORDER BY "priority" ASC
        "#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .ok()?;

    let mut operational = None;
    let mut degraded = None;
    let mut offline = None;
    for row in statuses {
        let id: Uuid = row.try_get("_id").ok()?;
        let is_op: bool = row.try_get("isOperationalState").unwrap_or(false);
        let is_off: bool = row.try_get("isOfflineState").unwrap_or(false);
        if is_op && operational.is_none() {
            operational = Some(id);
        } else if is_off && offline.is_none() {
            offline = Some(id);
        } else if !is_op && !is_off && degraded.is_none() {
            degraded = Some(id);
        }
    }
    let operational_status_id = operational?;
    let offline_status_id = offline?;
    let degraded_status_id = degraded.unwrap_or(offline_status_id);

    let alert_severities: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT "_id"
        FROM "AlertSeverity"
        WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", false) = false
        ORDER BY "order" ASC
        "#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let critical_alert_severity_id = alert_severities.first().copied();
    let warning_alert_severity_id = alert_severities
        .get(1)
        .copied()
        .or(critical_alert_severity_id);

    Some(AlertSeeds {
        operational_status_id,
        degraded_status_id,
        critical_alert_severity_id,
        warning_alert_severity_id,
    })
}

fn build_starter_monitor_steps(rule: &StarterAlertRule, seeds: &AlertSeeds) -> Value {
    let severity_id = if rule.is_critical {
        seeds.critical_alert_severity_id
    } else {
        seeds.warning_alert_severity_id
    };
    let alert_obj = json!({
        "id": Uuid::new_v4().to_string(),
        "title": rule.summary,
        "description": rule.description,
        "alertSeverityId": severity_id.map(|id| id.to_string()),
        "autoResolveAlert": true,
        "onCallPolicyIds": [],
    });

    json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": seeds.operational_status_id.to_string(),
            "monitorStepsInstanceArray": [
                {
                    "_type": "MonitorStep",
                    "value": {
                        "id": Uuid::new_v4().to_string(),
                        "metricMonitor": {
                            "queryLanguage": "PromQL",
                            "promQLQuery": rule.promql,
                            "metricViewConfig": {
                                "queryConfigs": [],
                                "formulaConfigs": []
                            },
                            "rollingTime": rule.rolling_time,
                            "telemetryServiceIds": []
                        },
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [
                                    {
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": Uuid::new_v4().to_string(),
                                            "name": rule.name,
                                            "description": rule.summary,
                                            "filterCondition": "All",
                                            "filters": [
                                                {
                                                    "checkOn": "Metric Value",
                                                    "filterType": rule.filter_type,
                                                    "value": rule.threshold,
                                                    "metricMonitorOptions": {
                                                        "metricAlias": "promql",
                                                        "metricAggregationType": "Avg"
                                                    }
                                                }
                                            ],
                                            "changeMonitorStatus": true,
                                            "monitorStatusId": seeds.degraded_status_id.to_string(),
                                            "createAlerts": true,
                                            "alerts": [alert_obj],
                                            "createIncidents": false,
                                            "incidents": []
                                        }
                                    },
                                    {
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": Uuid::new_v4().to_string(),
                                            "name": "Operational",
                                            "description": "Metric recovered within threshold.",
                                            "filterCondition": "All",
                                            "filters": [],
                                            "changeMonitorStatus": true,
                                            "monitorStatusId": seeds.operational_status_id.to_string(),
                                            "createAlerts": false,
                                            "alerts": [],
                                            "createIncidents": false,
                                            "incidents": []
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }
            ]
        }
    })
}

async fn create_starter_monitors(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Option<Uuid>,
) -> Vec<Uuid> {
    let Some(seeds) = read_alert_seeds(pool, project_id).await else {
        tracing::warn!(
            project_id = %project_id,
            "Monitor This OneUptime: project has no operational/offline monitor statuses, skipping starter monitors."
        );
        return Vec::new();
    };

    let mut created_ids = Vec::new();
    for rule in STARTER_ALERT_RULES {
        let monitor_id = Uuid::new_v4();
        let name = pick_numbered_name(pool, "Monitor", project_id, rule.name).await;
        let steps = build_starter_monitor_steps(rule, &seeds);
        match sqlx::query(
            r#"
            INSERT INTO "Monitor" (
                "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
                "description", "monitorType", "currentMonitorStatusId",
                "monitoringInterval", "monitorSteps", "isArchived", "createdByUserId"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'Metrics', $6, '* * * * *', $7, false, $8)
            "#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .bind(&name)
        .bind(unique_slug(&name, monitor_id))
        .bind(rule.description)
        .bind(seeds.operational_status_id)
        .bind(&steps)
        .bind(user_id)
        .execute(pool)
        .await
        {
            Ok(_) => created_ids.push(monitor_id),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    monitor = rule.name,
                    "Monitor This OneUptime: could not create starter monitor."
                );
            }
        }
    }
    created_ids
}

async fn record_self_monitoring_audit(
    pool: &PgPool,
    event_type: &'static str,
    template: &str,
    user_id: Option<&str>,
    project_id: Option<Uuid>,
    settings: &StoredSelfMonitoringSettings,
) {
    let mut values = Map::new();
    values.insert(
        "userId".to_string(),
        Value::String(user_id.unwrap_or("unknown").to_string()),
    );
    if let Some(pid) = project_id {
        values.insert("projectId".to_string(), Value::String(pid.to_string()));
    }
    let entry = InstanceHealthLogEntry {
        event_type,
        status: "Succeeded",
        template: template.to_string(),
        values,
        metadata: settings_to_json(settings),
        completed_at: Some(Utc::now()),
    };
    tracing::info!("{}", entry.message());

    let table_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = 'InstanceHealthLog')"#,
    )
    .fetch_one(pool)
    .await
    .unwrap_or(false);
    if !table_exists {
        return;
    }
    if let Err(err) = entry.write(pool).await {
        tracing::error!(
            error = %err,
            event_type,
            "Could not record Monitor This OneUptime change in InstanceHealthLog."
        );
    }
}

/// Turns on Monitor This OneUptime (`SelfMonitoringSetup.turnOn`).
pub(super) async fn turn_on(
    state: &AdminState,
    pool: &PgPool,
    user_id: Option<&str>,
) -> Result<(), SelfMonitoringError> {
    if state.health_settings().is_billing_enabled {
        return Err(SelfMonitoringError::BadData(
            SELF_MONITORING_ON_CLOUD_MESSAGE.to_string(),
        ));
    }

    let lock = acquire_setup_lock(state, LOCK_ACQUIRE_TIMEOUT).await?;
    let result = turn_on_locked(state, pool, user_id).await;
    release_setup_lock(lock).await;
    result
}

async fn turn_on_locked(
    state: &AdminState,
    pool: &PgPool,
    user_id: Option<&str>,
) -> Result<(), SelfMonitoringError> {
    let user_uuid = user_id.and_then(|s| Uuid::parse_str(s.trim()).ok());
    let mut settings = read_stored_settings(pool)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;

    let existing_project: Option<Uuid> = match settings.project_id {
        Some(pid) => sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?,
        None => None,
    };

    let is_new_project = existing_project.is_none();
    let project_id = match existing_project {
        Some(pid) => pid,
        None => {
            let pid = create_self_monitoring_project(pool, user_uuid)
                .await
                .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
            settings.project_id = Some(pid);
            settings.telemetry_ingestion_key_id = None;
            settings.dashboard_id = None;
            settings.monitor_ids.clear();
            write_stored_settings(pool, &settings)
                .await
                .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
            pid
        }
    };

    let key_usable = match settings.telemetry_ingestion_key_id {
        Some(kid) => is_ingestion_key_usable(pool, project_id, kid).await,
        None => false,
    };
    if !key_usable {
        let key_id = create_ingestion_key(pool, state, project_id, user_uuid)
            .await
            .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
        settings.telemetry_ingestion_key_id = Some(key_id);
        write_stored_settings(pool, &settings)
            .await
            .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
    }

    if is_new_project || settings.dashboard_id.is_none() {
        if let Some(dashboard_id) = create_dashboard(pool, project_id, user_uuid).await {
            settings.dashboard_id = Some(dashboard_id);
            write_stored_settings(pool, &settings)
                .await
                .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
        }
    }

    if is_new_project || settings.monitor_ids.is_empty() {
        let monitor_ids = create_starter_monitors(pool, project_id, user_uuid).await;
        if !monitor_ids.is_empty() {
            settings.monitor_ids = monitor_ids;
            write_stored_settings(pool, &settings)
                .await
                .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;
        }
    }

    settings.enabled = true;
    settings.changed_at = Some(Utc::now().to_rfc3339());
    settings.changed_by_user_id = user_uuid;
    write_stored_settings(pool, &settings)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;

    record_self_monitoring_audit(
        pool,
        "SelfMonitoringTurnedOn",
        AUDIT_TURNED_ON_TEMPLATE,
        user_id,
        Some(project_id),
        &settings,
    )
    .await;

    Ok(())
}

/// Turns off Monitor This OneUptime while preserving provisioned resources (`SelfMonitoringSetup.turnOff`).
pub(super) async fn turn_off(
    state: &AdminState,
    pool: &PgPool,
    user_id: Option<&str>,
) -> Result<(), SelfMonitoringError> {
    let lock = acquire_setup_lock(state, LOCK_ACQUIRE_TIMEOUT).await?;
    let result = turn_off_locked(pool, user_id).await;
    release_setup_lock(lock).await;
    result
}

async fn turn_off_locked(pool: &PgPool, user_id: Option<&str>) -> Result<(), SelfMonitoringError> {
    let user_uuid = user_id.and_then(|s| Uuid::parse_str(s.trim()).ok());
    let mut settings = read_stored_settings(pool)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;

    settings.enabled = false;
    settings.changed_at = Some(Utc::now().to_rfc3339());
    settings.changed_by_user_id = user_uuid;
    write_stored_settings(pool, &settings)
        .await
        .map_err(|err| SelfMonitoringError::Internal(err.to_string()))?;

    record_self_monitoring_audit(
        pool,
        "SelfMonitoringTurnedOff",
        AUDIT_TURNED_OFF_TEMPLATE,
        user_id,
        None,
        &settings,
    )
    .await;

    Ok(())
}
