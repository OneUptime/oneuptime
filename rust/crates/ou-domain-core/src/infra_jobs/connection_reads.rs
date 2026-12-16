//! Live scheduler and single-connection reader executors for Cloud, Meraki (Network
//! Controller), Device Management (MDM), and Azure Event Hubs connections (`#14467` Finding 1).
//!
//! Overrides the placeholder sweeps in `ou-workers/src/executors/domain_sweeps.rs` and
//! `domain_jobs.rs` via `infra_jobs::register_executors` (which runs after `ou-workers`).
//! Every due read queues a named job onto `"Worker"` at the connection's own interval and
//! writes truthful `lastPulledAt` / `lastSuccessfulPullAt` / `lastError` / `lastPullResult`
//! outcomes — never falsely showing a connection as "Working".

use crate::cloud_parity::normalize_cloud_provider;
use crate::live_clients::{
    test_device_management_connection, LiveCloudConnectionClient, LiveControllerProber,
    CLOUD_CONNECTION_READ_QUEUE, DEVICE_MANAGEMENT_READ_QUEUE, NETWORK_CONTROLLER_READ_QUEUE,
    WORKER_QUEUE_NAME,
};
use crate::state::{CloudConnectionClient, ControllerProber};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

const VALID_INTERVALS_MINUTES: &[i64] = &[5, 10, 15, 30, 60];
const PAGE_SIZE: i64 = 200;

/// Catalog job names overridden by this module.
pub const CLOUD_READ_DUE_JOB: &str = "CloudConnection:ReadDueConnections";
/// Catalog job name for reading a single cloud connection.
pub const CLOUD_READ_ONE_JOB: &str = CLOUD_CONNECTION_READ_QUEUE;
/// Catalog job name for sweeping due network controller connections.
pub const CONTROLLER_READ_DUE_JOB: &str = "NetworkControllerConnection:ReadDueConnections";
/// Catalog job name for reading a single network controller connection.
pub const CONTROLLER_READ_ONE_JOB: &str = NETWORK_CONTROLLER_READ_QUEUE;
/// Catalog job name for sweeping due device management connections.
pub const MDM_READ_DUE_JOB: &str = "DeviceManagementConnection:ReadDueConnections";
/// Catalog job name for reading a single device management connection.
pub const MDM_READ_ONE_JOB: &str = DEVICE_MANAGEMENT_READ_QUEUE;
/// Catalog job name for sweeping due Azure Event Hubs streaming connections.
pub const EVENT_HUBS_READ_DUE_JOB: &str = "CloudStream:ReadDueEventHubs";
/// Catalog job name for reading a single Azure Event Hubs streaming connection.
pub const EVENT_HUBS_READ_ONE_JOB: &str = "CloudStream:ReadEventHubs";

/// Computes a connection's configured polling interval in minutes (falling back to the
/// provider default matching Node's `CloudConnectionScheduler` / `NetworkControllerReadRunner`
/// / `DeviceManagementReadRunner`).
pub fn configured_read_interval_minutes(
    provider: &str,
    config: Option<&Value>,
    default_min: i64,
) -> i64 {
    let from_cfg = config
        .and_then(|c| c.get("readIntervalInMinutes"))
        .and_then(Value::as_i64);
    if let Some(iv) = from_cfg {
        if VALID_INTERVALS_MINUTES.contains(&iv) {
            return iv;
        }
    }
    match normalize_cloud_provider(provider) {
        Some("aws") => 10,
        Some("azure") | Some("gcp") => 5,
        _ => default_min,
    }
}

fn next_pull_after_outcome(
    now: DateTime<Utc>,
    interval_min: i64,
    status: &str,
    failure_kind: Option<&str>,
) -> DateTime<Utc> {
    let mins = match status {
        "pass" | "warn" => interval_min,
        _ => match failure_kind {
            Some("authentication") | Some("permission") => 60,
            _ => interval_min.max(15),
        },
    };
    now + ChronoDuration::minutes(mins)
}

fn iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Sweeps due enabled connections for `table` and queues named `<job_name>` jobs onto `"Worker"`,
/// advancing `nextPullAt` to each connection's own interval WITHOUT faking `lastPulledAt`.
pub async fn enqueue_due_connection_reads(
    pool: &PgPool,
    table: &str,
    job_name: &str,
    id_field: &str,
    default_interval_min: i64,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let queue = PgJobQueue::new(pool.clone());
    if let Err(err) = queue.ensure_schema().await {
        tracing::warn!("Could not ensure ou_jobs schema for {job_name}: {err}");
    }

    let select_sql = format!(
        r#"SELECT "_id", "projectId", "provider", "config"
           FROM "{table}"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ("nextPullAt" IS NULL OR "nextPullAt" <= $1)
             AND "_id" > $2
           ORDER BY "_id" ASC
           LIMIT $3"#
    );
    let update_sql = format!(
        r#"UPDATE "{table}"
           SET "nextPullAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );

    let mut cursor = Uuid::nil();
    let mut queued = 0u64;
    let minute_bucket = now.timestamp() / 60;

    loop {
        let rows = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
            .bind(now)
            .bind(cursor)
            .bind(PAGE_SIZE)
            .fetch_all(pool)
            .await?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len() as i64;
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            cursor = id;
            let project_id: Uuid = row.try_get("projectId")?;
            let provider: String = row.try_get("provider").unwrap_or_default();
            let config: Option<Value> = row.try_get("config").unwrap_or(None);

            let interval_min =
                configured_read_interval_minutes(&provider, config.as_ref(), default_interval_min);
            let next_pull_at = now + ChronoDuration::minutes(interval_min);

            sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                .bind(id)
                .bind(next_pull_at)
                .execute(pool)
                .await?;

            let mut job = EnqueueJob::new(
                WORKER_QUEUE_NAME,
                json!({
                    "jobName": job_name,
                    "data": {
                        "connectionId": id.to_string(),
                        id_field: id.to_string(),
                        "projectId": project_id.to_string(),
                    },
                }),
            );
            job.idempotency_key = Some(format!(
                "{}:{}:{}",
                job_name.to_ascii_lowercase(),
                id,
                minute_bucket
            ));
            if let Err(err) = queue.enqueue(&job).await {
                tracing::warn!("Could not enqueue {job_name} for {id}: {err}");
                continue;
            }
            queued += 1;
        }
        if page_len < PAGE_SIZE {
            break;
        }
    }

    Ok(queued)
}

/// Reads a single `CloudConnection` using the live provider client and records truthful
/// `lastPulledAt`, `lastSuccessfulPullAt` (only on success), `lastError`, `lastPullResult`,
/// and `nextPullAt`.
pub async fn read_single_cloud_connection(
    pool: &PgPool,
    connection_id: Uuid,
    encryption_secret: &str,
    probe_override_url: Option<&str>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "provider", "config", "isEnabled"
           FROM "CloudConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(false);
    };
    let is_enabled: bool = row.try_get("isEnabled").unwrap_or(false);
    if !is_enabled {
        return Ok(false);
    }
    let project_id: Uuid = row.try_get("projectId")?;
    let provider: String = row.try_get("provider").unwrap_or_default();
    let config: Option<Value> = row.try_get("config").unwrap_or(None);
    let interval_min = configured_read_interval_minutes(&provider, config.as_ref(), 10);

    let mut client = LiveCloudConnectionClient::new(pool.clone())
        .with_encryption_secrets(encryption_secret, None);
    if let Some(ov) = probe_override_url {
        client = client.with_probe_override_url(ov);
    }

    let payload = json!({
        "connectionId": connection_id.to_string(),
        "_projectId": project_id.to_string(),
        "_encryptionSecret": encryption_secret,
    });

    let outcome = match client.test_connection(&payload).await {
        Ok(val) => val,
        Err(err) => json!({
            "provider": provider,
            "status": "fail",
            "failureKind": "unavailable",
            "message": err.to_string(),
            "durationMs": 0,
        }),
    };

    let status = outcome
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("fail");
    let failure_kind = outcome.get("failureKind").and_then(Value::as_str);
    let message = outcome
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Cloud connection read failed.");
    let duration_ms = outcome
        .get("durationMs")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let resource_count = outcome
        .get("resourceCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let next_pull = next_pull_after_outcome(now, interval_min, status, failure_kind);

    if matches!(status, "pass" | "warn") {
        let summary = json!({
            "status": if status == "warn" { "partial" } else { "ok" },
            "finishedAt": iso(now),
            "durationMs": duration_ms,
            "resourcesFound": resource_count,
            "accounts": outcome.get("accounts").cloned().unwrap_or_else(|| json!([])),
            "warnings": if status == "warn" { json!([message]) } else { json!([]) },
        });
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "lastPulledAt" = $2,
                   "lastSuccessfulPullAt" = $2,
                   "lastError" = NULL,
                   "lastPullResult" = $3,
                   "nextPullAt" = $4,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(now)
        .bind(summary)
        .bind(next_pull)
        .execute(pool)
        .await?;
    } else {
        let summary = json!({
            "status": "failed",
            "failureKind": failure_kind.unwrap_or("unavailable"),
            "message": message,
            "finishedAt": iso(now),
            "durationMs": duration_ms,
            "warnings": [],
        });
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "lastPulledAt" = $2,
                   "lastError" = $3,
                   "lastPullResult" = $4,
                   "nextPullAt" = $5,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(now)
        .bind(message)
        .bind(summary)
        .bind(next_pull)
        .execute(pool)
        .await?;
    }
    Ok(true)
}

/// Reads a single `NetworkControllerConnection` (Meraki) and records truthful read status.
pub async fn read_single_controller_connection(
    pool: &PgPool,
    connection_id: Uuid,
    encryption_secret: &str,
    meraki_base_url_override: Option<&str>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "provider", "config", "isEnabled"
           FROM "NetworkControllerConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(false);
    };
    let is_enabled: bool = row.try_get("isEnabled").unwrap_or(false);
    if !is_enabled {
        return Ok(false);
    }
    let project_id: Uuid = row.try_get("projectId")?;
    let provider: String = row.try_get("provider").unwrap_or_default();
    let config: Option<Value> = row.try_get("config").unwrap_or(None);
    let interval_min = configured_read_interval_minutes(&provider, config.as_ref(), 15);

    let prober = match meraki_base_url_override {
        Some(base) => LiveControllerProber::with_meraki_base_url(pool.clone(), base)
            .with_encryption_secrets(encryption_secret, None),
        None => {
            LiveControllerProber::new(pool.clone()).with_encryption_secrets(encryption_secret, None)
        }
    };
    let payload = json!({
        "connectionId": connection_id.to_string(),
        "_projectId": project_id.to_string(),
        "_encryptionSecret": encryption_secret,
    });
    let outcome = match prober.test_connection(&payload).await {
        Ok(val) => val,
        Err(err) => json!({
            "provider": provider,
            "status": "fail",
            "failureKind": "unavailable",
            "message": err.to_string(),
            "durationMs": 0,
        }),
    };

    let status = outcome
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("fail");
    let failure_kind = outcome.get("failureKind").and_then(Value::as_str);
    let message = outcome
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Network controller read failed.");
    let duration_ms = outcome
        .get("durationMs")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let next_pull = next_pull_after_outcome(now, interval_min, status, failure_kind);

    if matches!(status, "pass" | "warn") {
        let summary = json!({
            "status": if status == "warn" { "partial" } else { "ok" },
            "finishedAt": iso(now),
            "durationMs": duration_ms,
            "networkCount": outcome.get("networkCount").cloned().unwrap_or_else(|| json!(0)),
            "applianceCount": outcome.get("applianceCount").cloned().unwrap_or_else(|| json!(0)),
            "warnings": if status == "warn" { json!([message]) } else { json!([]) },
        });
        sqlx::query(
            r#"UPDATE "NetworkControllerConnection"
               SET "lastPulledAt" = $2,
                   "lastSuccessfulPullAt" = $2,
                   "lastError" = NULL,
                   "lastPullResult" = $3,
                   "nextPullAt" = $4,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(now)
        .bind(summary)
        .bind(next_pull)
        .execute(pool)
        .await?;
    } else {
        let summary = json!({
            "status": "failed",
            "failureKind": failure_kind.unwrap_or("unavailable"),
            "message": message,
            "finishedAt": iso(now),
            "durationMs": duration_ms,
            "warnings": [],
        });
        sqlx::query(
            r#"UPDATE "NetworkControllerConnection"
               SET "lastPulledAt" = $2,
                   "lastError" = $3,
                   "lastPullResult" = $4,
                   "nextPullAt" = $5,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(now)
        .bind(message)
        .bind(summary)
        .bind(next_pull)
        .execute(pool)
        .await?;
    }
    Ok(true)
}

/// Reads a single `DeviceManagementConnection` (Esper/Intune/Workspace ONE/SOTI) and records
/// truthful read status.
pub async fn read_single_mdm_connection(
    pool: &PgPool,
    connection_id: Uuid,
    encryption_secret: &str,
    base_url_override: Option<&str>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "provider", "config", "isEnabled"
           FROM "DeviceManagementConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(false);
    };
    let is_enabled: bool = row.try_get("isEnabled").unwrap_or(false);
    if !is_enabled {
        return Ok(false);
    }
    let project_id: Uuid = row.try_get("projectId")?;
    let provider: String = row.try_get("provider").unwrap_or_default();
    let config: Option<Value> = row.try_get("config").unwrap_or(None);
    let interval_min = configured_read_interval_minutes(&provider, config.as_ref(), 15);

    let payload = json!({ "connectionId": connection_id.to_string() });
    let outcome = match test_device_management_connection(
        Some(pool),
        &project_id.to_string(),
        &payload,
        Some(encryption_secret),
        None,
        base_url_override,
    )
    .await
    {
        Ok(val) => val,
        Err(err) => json!({
            "provider": provider,
            "status": "fail",
            "failureKind": "unavailable",
            "message": err.to_string(),
            "durationMs": 0,
        }),
    };

    let status = outcome
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("fail");
    let failure_kind = outcome.get("failureKind").and_then(Value::as_str);
    let message = outcome
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Device management read failed.");
    let duration_ms = outcome
        .get("durationMs")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let next_pull = next_pull_after_outcome(now, interval_min, status, failure_kind);

    if matches!(status, "pass" | "warn") {
        let summary = json!({
            "status": "ok",
            "finishedAt": iso(now),
            "durationMs": duration_ms,
            "deviceCount": outcome.get("deviceCount").cloned().unwrap_or_else(|| json!(0)),
            "warnings": [],
        });
        sqlx::query(
            r#"UPDATE "DeviceManagementConnection"
               SET "lastPulledAt" = $2,
                   "lastSuccessfulPullAt" = $2,
                   "lastError" = NULL,
                   "lastPullResult" = $3,
                   "nextPullAt" = $4,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(now)
        .bind(summary)
        .bind(next_pull)
        .execute(pool)
        .await?;
    } else {
        let summary = json!({
            "status": "failed",
            "failureKind": failure_kind.unwrap_or("unavailable"),
            "message": message,
            "finishedAt": iso(now),
            "durationMs": duration_ms,
            "warnings": [],
        });
        sqlx::query(
            r#"UPDATE "DeviceManagementConnection"
               SET "lastPulledAt" = $2,
                   "lastError" = $3,
                   "lastPullResult" = $4,
                   "nextPullAt" = $5,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(now)
        .bind(message)
        .bind(summary)
        .bind(next_pull)
        .execute(pool)
        .await?;
    }
    Ok(true)
}

/// Sweeps enabled Azure streaming connections (`LOWER("provider") = 'azure'`,
/// fixing the `'Azure'` casing bug in `domain_jobs.rs:537`!) and queues
/// `CloudStream:ReadEventHubs` onto `"Worker"`.
pub async fn enqueue_due_azure_event_hubs(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let queue = PgJobQueue::new(pool.clone());
    if let Err(err) = queue.ensure_schema().await {
        tracing::warn!("Could not ensure ou_jobs schema for {EVENT_HUBS_READ_ONE_JOB}: {err}");
    }

    let mut cursor = Uuid::nil();
    let mut queued = 0u64;
    let minute_bucket = now.timestamp() / 60;

    loop {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId"
               FROM "CloudConnection"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND LOWER("provider") = 'azure'
                 AND "streamKeyCreatedAt" IS NOT NULL
                 AND "_id" > $1
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(cursor)
        .bind(PAGE_SIZE)
        .fetch_all(pool)
        .await?;

        if rows.is_empty() {
            break;
        }
        let len = rows.len() as i64;
        for (id, project_id) in rows {
            cursor = id;
            let mut job = EnqueueJob::new(
                WORKER_QUEUE_NAME,
                json!({
                    "jobName": EVENT_HUBS_READ_ONE_JOB,
                    "data": {
                        "connectionId": id.to_string(),
                        "cloudConnectionId": id.to_string(),
                        "projectId": project_id.to_string(),
                    },
                }),
            );
            job.idempotency_key = Some(format!("cloud-stream-event-hubs:{id}:{minute_bucket}"));
            if queue.enqueue(&job).await.is_ok() {
                queued += 1;
            }
        }
        if len < PAGE_SIZE {
            break;
        }
    }
    Ok(queued)
}

/// Records an honest status on `streamSummary` when an Azure Event Hubs read runs
/// (never falsely touching `lastPulledAt` / `lastSuccessfulPullAt`).
pub async fn record_event_hubs_read_attempt(
    pool: &PgPool,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let exists: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "CloudConnection"
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND LOWER("provider") = 'azure'"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;

    if exists.is_none() {
        return Ok(false);
    }

    let summary = json!({
        "status": "failed",
        "lastAttemptAt": iso(now),
        "lastError": "Azure Event Hubs AMQP streaming reader is not enabled on this worker build yet.",
    });
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "streamSummary" = COALESCE("streamSummary", '{}'::jsonb) || $2::jsonb,
               "updatedAt" = $3
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(summary)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(true)
}

fn payload_connection_id(payload: &Value, alt_key: &str) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    data.get("connectionId")
        .or_else(|| data.get(alt_key))
        .or_else(|| payload.get("connectionId"))
        .or_else(|| payload.get(alt_key))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

#[derive(Debug)]
struct ConnectionReadsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for ConnectionReadsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        let enc_secret = self.deps.service.encryption_secret();

        match spec.name {
            CLOUD_READ_DUE_JOB => {
                let n = enqueue_due_connection_reads(
                    &self.deps.pool,
                    "CloudConnection",
                    CLOUD_READ_ONE_JOB,
                    "cloudConnectionId",
                    10,
                    now,
                )
                .await
                .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Queued {n} due cloud connection read(s)."),
                })
            }
            CLOUD_READ_ONE_JOB => {
                let Some(cid) = payload_connection_id(&ctx.payload, "cloudConnectionId") else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Skipped CloudConnection:Read without valid connectionId."
                            .to_string(),
                    });
                };
                let ran = read_single_cloud_connection(&self.deps.pool, cid, enc_secret, None, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: u64::from(ran),
                    summary: format!("Processed CloudConnection:Read for {cid}."),
                })
            }
            CONTROLLER_READ_DUE_JOB => {
                let n = enqueue_due_connection_reads(
                    &self.deps.pool,
                    "NetworkControllerConnection",
                    CONTROLLER_READ_ONE_JOB,
                    "networkControllerConnectionId",
                    15,
                    now,
                )
                .await
                .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Queued {n} due network controller connection read(s)."),
                })
            }
            CONTROLLER_READ_ONE_JOB => {
                let Some(cid) =
                    payload_connection_id(&ctx.payload, "networkControllerConnectionId")
                else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Skipped NetworkControllerConnection:Read without connectionId."
                            .to_string(),
                    });
                };
                let ran =
                    read_single_controller_connection(&self.deps.pool, cid, enc_secret, None, now)
                        .await
                        .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: u64::from(ran),
                    summary: format!("Processed NetworkControllerConnection:Read for {cid}."),
                })
            }
            MDM_READ_DUE_JOB => {
                let n = enqueue_due_connection_reads(
                    &self.deps.pool,
                    "DeviceManagementConnection",
                    MDM_READ_ONE_JOB,
                    "deviceManagementConnectionId",
                    15,
                    now,
                )
                .await
                .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Queued {n} due device management connection read(s)."),
                })
            }
            MDM_READ_ONE_JOB => {
                let Some(cid) = payload_connection_id(&ctx.payload, "deviceManagementConnectionId")
                else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Skipped DeviceManagementConnection:Read without connectionId."
                            .to_string(),
                    });
                };
                let ran = read_single_mdm_connection(&self.deps.pool, cid, enc_secret, None, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: u64::from(ran),
                    summary: format!("Processed DeviceManagementConnection:Read for {cid}."),
                })
            }
            EVENT_HUBS_READ_DUE_JOB => {
                let n = enqueue_due_azure_event_hubs(&self.deps.pool, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: n,
                    summary: format!("Queued {n} Azure Event Hubs streaming read(s)."),
                })
            }
            EVENT_HUBS_READ_ONE_JOB => {
                let Some(cid) = payload_connection_id(&ctx.payload, "cloudConnectionId") else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "Skipped CloudStream:ReadEventHubs without connectionId."
                            .to_string(),
                    });
                };
                let ran = record_event_hubs_read_attempt(&self.deps.pool, cid, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: u64::from(ran),
                    summary: format!("Processed CloudStream:ReadEventHubs for {cid}."),
                })
            }
            other => Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("Unhandled connection read job: {other}"),
            }),
        }
    }
}

/// Registers all Cloud, Meraki, MDM, and Azure Event Hubs job executors onto `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let exec: Arc<dyn DomainJobExecutor> = Arc::new(ConnectionReadsExecutor { deps: deps.clone() });
    for job_name in [
        CLOUD_READ_DUE_JOB,
        CLOUD_READ_ONE_JOB,
        CONTROLLER_READ_DUE_JOB,
        CONTROLLER_READ_ONE_JOB,
        MDM_READ_DUE_JOB,
        MDM_READ_ONE_JOB,
        EVENT_HUBS_READ_DUE_JOB,
        EVENT_HUBS_READ_ONE_JOB,
    ] {
        registry.register_job(job_name, Arc::clone(&exec));
    }
}
