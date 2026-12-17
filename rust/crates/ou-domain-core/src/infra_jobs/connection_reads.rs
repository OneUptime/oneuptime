//! Live scheduler and single-connection reader executors for Cloud, Meraki (Network
//! Controller), Device Management (MDM), and Azure Event Hubs connections (`#14467` Finding 1).
//!
//! Overrides the placeholder sweeps in `ou-workers/src/executors/domain_sweeps.rs` and
//! `domain_jobs.rs` via `infra_jobs::register_executors` (which runs after `ou-workers`).
//! Every due read queues a named job onto `"Worker"` at the connection's own interval and
//! writes truthful `lastPulledAt` / `lastSuccessfulPullAt` / `lastError` / `lastPullResult`
//! outcomes — never falsely showing a connection as "Working".

use crate::cloud_costs::lane::{run_costs, CostLane};
use crate::cloud_parity::normalize_cloud_provider;
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use crate::device_management::check_ins::{record_connection_reads, ReadConnection, ReadWent};
use crate::device_management::device::Provider;
use crate::device_management::runner::{FleetOutcome, FleetReader};
use crate::device_management::settings;
use crate::device_management::sync::Owner;
use crate::device_management::transport::Guarded;
use crate::live_clients::{
    connection_read_job, LiveCloudConnectionClient,
    CLOUD_CONNECTION_READ_QUEUE, DEVICE_MANAGEMENT_READ_QUEUE, NETWORK_CONTROLLER_READ_QUEUE,
    WORKER_QUEUE_NAME,
};
use crate::network_controller::runner::{
    is_telemetry_allowed, ControllerReader, ReadOutcome, DEFAULT_READ_INTERVAL,
};
use crate::state::CloudConnectionClient;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, SubsecRound, Utc};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::finding_alerts::server_url;
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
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

/// Claims the enabled connections of `table` whose read is due and queues a `job_name` job for
/// each (`DueConnectionReads.claimAndQueue`): `nextPullAt` moves one of the connection's own
/// intervals on, and nothing says the connection was read. One another server is claiming is
/// left to it, and one whose job could not be queued is due again at once.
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
        r#"SELECT "_id", "projectId", "provider", "config", "nextPullAt"
           FROM "{table}"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ("nextPullAt" IS NULL OR "nextPullAt" <= $1)
             AND "_id" > $2
           ORDER BY "_id" ASC
           LIMIT $3"#
    );
    let claim_sql = format!(
        r#"UPDATE "{table}" SET "nextPullAt" = $2
           WHERE "_id" IN (
             SELECT "_id" FROM "{table}"
             WHERE "_id" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
               AND ("nextPullAt" IS NULL OR "nextPullAt" <= $3)
             FOR NO KEY UPDATE SKIP LOCKED
           )"#
    );
    let release_sql =
        format!(r#"UPDATE "{table}" SET "nextPullAt" = $3 WHERE "_id" = $1 AND "nextPullAt" = $2"#);

    let mut cursor = Uuid::nil();
    let mut queued = 0u64;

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
            let previous: Option<DateTime<Utc>> = row.try_get("nextPullAt")?;

            let interval_min =
                configured_read_interval_minutes(&provider, config.as_ref(), default_interval_min);
            // As the database keeps it, so the release finds it.
            let claimed_until = (now + ChronoDuration::minutes(interval_min)).trunc_subsecs(3);
            let claimed = sqlx::query(sqlx::AssertSqlSafe(claim_sql.as_str()))
                .bind(id)
                .bind(claimed_until)
                .bind(now)
                .execute(pool)
                .await?
                .rows_affected();
            if claimed == 0 {
                continue;
            }

            let job =
                connection_read_job(job_name, id_field, &id.to_string(), &project_id.to_string());
            if let Err(err) = queue.enqueue(&job).await {
                tracing::warn!("Could not enqueue {job_name} for {id}: {err}");
                sqlx::query(sqlx::AssertSqlSafe(release_sql.as_str()))
                    .bind(id)
                    .bind(claimed_until)
                    .bind(previous)
                    .execute(pool)
                    .await?;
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

/// What a cloud connection's read reads its accounts' costs with (Node's `runCosts` lane of
/// `CloudConnectionPullRunner`): the stores the costs are kept in, the clouds' clients - or
/// why there are none - and this server's address, for a new account's link.
#[derive(Debug, Clone)]
pub struct CostReading {
    /// The stores, and the budgets checked once the costs are kept.
    pub deps: ExecutorDeps,
    /// The clouds' clients, or why they could not be made.
    pub clouds: Result<Clouds, String>,
    /// This server's address (`HTTP_PROTOCOL` and `HOST`).
    pub base_url: String,
}

impl CostReading {
    /// The real clouds, as this server reaches them.
    pub fn of(deps: &ExecutorDeps) -> Self {
        Self {
            deps: deps.clone(),
            clouds: Clouds::new(Arc::clone(&deps.env)),
            base_url: server_url(deps, ""),
        }
    }
}

/// How a failure is sorted on the connection's list (`CloudConnectionFailureKind`).
fn failure_kind_word(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::Authentication => "authentication",
        FailureKind::Permission => "permission",
        FailureKind::Settings => "settings",
        FailureKind::RateLimited => "rate-limited",
        FailureKind::Unavailable => "unavailable",
        FailureKind::Other => "other",
    }
}

/// The text items of a JSON array.
fn strings_of(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The most warnings a read's summary keeps (`warnings.slice(0, 10)`).
const SUMMARY_WARNINGS: usize = 10;

/// What a read's costs lane did: its warnings, the read state it leaves, or the refused
/// credential that fails the read.
enum CostsOutcome {
    /// The costs were read (or were not due); the warnings, and the state to keep.
    Read {
        warnings: Vec<String>,
        state: Map<String, Value>,
    },
    /// A credential the billing refused: the read fails.
    Refused(CloudError),
}

/// The connection's costs lane (`CloudConnectionLanes.runCosts`), once its sign-in passed.
#[allow(clippy::too_many_arguments)]
async fn read_costs(
    costs: &CostReading,
    row: &sqlx::postgres::PgRow,
    connection_id: Uuid,
    project_id: Uuid,
    provider: &str,
    config: Option<&Value>,
    encryption_secret: &str,
    accounts: &[String],
    interval_min: i64,
    now: DateTime<Utc>,
) -> CostsOutcome {
    let mut state: Map<String, Value> = row
        .try_get::<Option<Value>, _>("pullState")
        .ok()
        .flatten()
        .and_then(|state| state.as_object().cloned())
        .unwrap_or_default();
    let clouds = match &costs.clouds {
        Ok(clouds) => clouds,
        Err(error) => {
            return CostsOutcome::Read {
                warnings: vec![format!("The accounts' costs were not read: {error}")],
                state,
            }
        }
    };
    let secrets_text: Option<String> = row.try_get("secretsText").unwrap_or(None);
    let previous_secret = costs.deps.env.previous_encryption_secret();
    let settings = match ConnectionSettings::from_row(
        project_id,
        connection_id,
        provider,
        config,
        secrets_text.as_deref().unwrap_or(""),
        encryption_secret,
        previous_secret.as_deref(),
    ) {
        Ok(settings) => settings,
        Err(error) => {
            return CostsOutcome::Read {
                warnings: vec![format!("The accounts' costs were not read: {error}")],
                state,
            }
        }
    };
    let name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();
    // The accounts the read reached, as Node's read kept them for its lanes.
    if !accounts.is_empty() {
        state.insert("accounts".to_string(), json!(accounts));
    }
    let lane = CostLane {
        deps: &costs.deps,
        clouds,
        settings: &settings,
        connection_name: &name,
        base_url: &costs.base_url,
        accounts,
        read_interval: ChronoDuration::minutes(interval_min.max(1)),
        evaluate_budgets: true,
    };
    match run_costs(&lane, &mut state, now).await {
        Ok(outcome) => CostsOutcome::Read {
            warnings: outcome.warnings,
            state,
        },
        Err(error) => CostsOutcome::Refused(error),
    }
}

/// Reads a single `CloudConnection` (Node's `CloudConnectionPullRunner.read`): signs in with
/// the live provider client and, when it may, reads what its accounts cost (`costs`, kept in
/// `CloudCostV1` and on each account, its budgets checked after). It records truthful
/// `lastPulledAt`, `lastSuccessfulPullAt` (only on success), `lastError`, `lastPullResult`
/// (the summary the connection's list reads), `pullState` and `nextPullAt`.
pub async fn read_single_cloud_connection(
    pool: &PgPool,
    connection_id: Uuid,
    encryption_secret: &str,
    probe_override_url: Option<&str>,
    costs: Option<&CostReading>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "provider", "config", "isEnabled",
                  "secrets"::text AS "secretsText", "pullState", "lastPullResult"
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
    let previous: Option<Value> = row.try_get("lastPullResult").unwrap_or(None);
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

    let mut status = outcome
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("fail")
        .to_string();
    let mut failure_kind = outcome
        .get("failureKind")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut message = outcome
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Cloud connection read failed.")
        .to_string();
    let duration_ms = outcome
        .get("durationMs")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    // The accounts the read reached, by id: an Azure test names its subscriptions by name.
    let accounts = strings_of(
        outcome
            .get("accountIds")
            .or_else(|| outcome.get("accounts")),
    );

    // What the accounts cost, on its own slower beat, once the sign-in passed.
    let mut warnings: Vec<String> = if status == "warn" {
        vec![message.clone()]
    } else {
        Vec::new()
    };
    let mut state: Option<Map<String, Value>> = None;
    if let (Some(costs), "pass" | "warn") = (costs, status.as_str()) {
        match read_costs(
            costs,
            &row,
            connection_id,
            project_id,
            &provider,
            config.as_ref(),
            encryption_secret,
            &accounts,
            interval_min,
            now,
        )
        .await
        {
            CostsOutcome::Read {
                warnings: lane_warnings,
                state: kept,
            } => {
                warnings.extend(lane_warnings);
                state = Some(kept);
            }
            CostsOutcome::Refused(error) => {
                status = "fail".to_string();
                failure_kind = Some(failure_kind_word(error.kind).to_string());
                message = error.message;
            }
        }
    }
    let next_pull = next_pull_after_outcome(now, interval_min, &status, failure_kind.as_deref());

    if matches!(status.as_str(), "pass" | "warn") {
        warnings.truncate(SUMMARY_WARNINGS);
        let summary = json!({
            "status": if status == "warn" { "partial" } else { "success" },
            "accounts": accounts,
            "resourceCount": outcome.get("resourceCount").and_then(Value::as_u64).unwrap_or(0),
            "resourceTypes": outcome.get("resourceTypes").cloned().unwrap_or_else(|| json!([])),
            "regions": outcome.get("regions").cloned().unwrap_or_else(|| json!([])),
            "newResources": 0,
            "archivedResources": 0,
            "pointsWritten": 0,
            "changesRecorded": 0,
            "requestCount": 0,
            "warnings": warnings,
            "durationMs": duration_ms,
            "finishedAt": iso(now),
        });
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "lastPulledAt" = $2,
                   "lastSuccessfulPullAt" = $2,
                   "lastError" = NULL,
                   "lastPullResult" = $3,
                   "nextPullAt" = $4,
                   "pullState" = COALESCE($5, "pullState"),
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(now)
        .bind(summary)
        .bind(next_pull)
        .bind(state.map(Value::Object))
        .execute(pool)
        .await?;
    } else {
        // What the connection held before stays on the list; the status says it failed.
        let held = |key: &str| {
            previous
                .as_ref()
                .and_then(|summary| summary.get(key))
                .cloned()
        };
        let summary = json!({
            "status": "failed",
            "accounts": held("accounts").filter(Value::is_array).unwrap_or_else(|| json!([])),
            "resourceCount": held("resourceCount").filter(Value::is_u64).unwrap_or_else(|| json!(0)),
            "resourceTypes": held("resourceTypes").filter(Value::is_array).unwrap_or_else(|| json!([])),
            "regions": held("regions").filter(Value::is_array).unwrap_or_else(|| json!([])),
            "newResources": 0,
            "archivedResources": 0,
            "pointsWritten": 0,
            "changesRecorded": 0,
            "requestCount": 0,
            "warnings": [],
            "failureKind": failure_kind.as_deref().unwrap_or("unavailable"),
            "durationMs": duration_ms,
            "finishedAt": iso(now),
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
        .bind(&message)
        .bind(summary)
        .bind(next_pull)
        .execute(pool)
        .await?;
    }
    Ok(true)
}

/// Claims the device management connections whose read is due and queues their jobs, and
/// records for each how long since it was last read (`DeviceManagementScheduler`'s
/// `enqueueDueConnections`): so the alert of a connection nothing can read any more still
/// rises. One that was never scheduled has nothing due of it yet.
pub async fn enqueue_due_fleet_reads(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    env: &EnvSource,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let due = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "provider", "config", "createdAt",
             "lastSuccessfulPullAt", "lastError"
           FROM "DeviceManagementConnection"
           WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE
             AND "nextPullAt" IS NOT NULL AND "nextPullAt" <= $1"#,
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    let queued = enqueue_due_connection_reads(
        pool,
        "DeviceManagementConnection",
        MDM_READ_ONE_JOB,
        "deviceManagementConnectionId",
        settings::DEFAULT_READ_INTERVAL,
        now,
    )
    .await?;
    let mut allowed: HashMap<Uuid, bool> = HashMap::new();
    let mut reads = Vec::new();
    for row in &due {
        let project_id: Uuid = row.try_get("projectId")?;
        let is_allowed = match allowed.get(&project_id) {
            Some(is_allowed) => *is_allowed,
            None => {
                let is_allowed = is_telemetry_allowed(pool, env, project_id).await?;
                allowed.insert(project_id, is_allowed);
                is_allowed
            }
        };
        if !is_allowed {
            continue;
        }
        let config: Option<Value> = row.try_get("config")?;
        let provider: String = row.try_get("provider")?;
        let connection = ReadConnection {
            owner: Owner {
                project_id,
                connection_id: row.try_get("_id")?,
            },
            name: row.try_get("name")?,
            provider: Provider::read(&provider),
            interval_minutes: settings::read_interval(config.as_ref()),
            created_at: row.try_get("createdAt")?,
            last_successful_read_at: row.try_get("lastSuccessfulPullAt")?,
        };
        reads.push((connection, ReadWent::Due(row.try_get("lastError")?)));
    }
    let recorded = match clickhouse {
        Some(clickhouse) => record_connection_reads(pool, clickhouse, &reads, now).await,
        None => Err("this server has no telemetry store.".to_string()),
    };
    if let Err(error) = recorded {
        tracing::error!(
            "Device management connections due for a read: how long since each last read could not be recorded for their alerts: {error}"
        );
    }
    Ok(queued)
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
    /// What a cloud connection's read reads its accounts' costs with.
    costs: CostReading,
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
                let ran = read_single_cloud_connection(
                    &self.deps.pool,
                    cid,
                    enc_secret,
                    None,
                    Some(&self.costs),
                    now,
                )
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
                    DEFAULT_READ_INTERVAL,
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
                let reader = ControllerReader {
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    env: &self.deps.env,
                    meraki: None,
                };
                Ok(match reader.run(cid, now).await.map_err(failed)? {
                    ReadOutcome::Skipped => JobExecutionResult {
                        records_processed: 0,
                        summary: format!("Skipped NetworkControllerConnection:Read for {cid}."),
                    },
                    ReadOutcome::Ran(summary) => JobExecutionResult {
                        records_processed: summary.rows_written,
                        summary: format!(
                            "Read network controller connection {cid}: {}, {} row(s) of traffic stored.",
                            summary.status.as_str(),
                            summary.rows_written
                        ),
                    },
                })
            }
            MDM_READ_DUE_JOB => {
                let n = enqueue_due_fleet_reads(
                    &self.deps.pool,
                    self.deps.clickhouse.as_ref(),
                    &self.deps.env,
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
                // `shouldBlockPrivateAddresses`: always on OneUptime Cloud.
                let blocks_private_addresses = self.deps.billing_enabled
                    || self.deps.env.parse_switch(
                        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
                        false,
                        false,
                        &mut Vec::new(),
                    );
                let reader = FleetReader {
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    env: &self.deps.env,
                    transport: Arc::new(Guarded::new(blocks_private_addresses)),
                    longest_pause: None,
                };
                Ok(match reader.run(cid, now).await.map_err(failed)? {
                    FleetOutcome::Skipped => JobExecutionResult {
                        records_processed: 0,
                        summary: format!("Skipped DeviceManagementConnection:Read for {cid}."),
                    },
                    FleetOutcome::Ran(summary) => JobExecutionResult {
                        records_processed: summary.device_count,
                        summary: format!(
                            "Read device management connection {cid}: {}, {} device(s).",
                            summary.status.as_str(),
                            summary.device_count
                        ),
                    },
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
    let exec: Arc<dyn DomainJobExecutor> = Arc::new(ConnectionReadsExecutor {
        deps: deps.clone(),
        costs: CostReading::of(deps),
    });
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
