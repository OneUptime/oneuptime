//! Live scheduler and single-connection reader executors for Cloud, Meraki (Network
//! Controller), Device Management (MDM), and Azure Event Hubs connections (`#14467` Finding 1).
//!
//! Overrides the placeholder sweeps in `ou-workers/src/executors/domain_sweeps.rs` and
//! `domain_jobs.rs` via `infra_jobs::register_executors` (which runs after `ou-workers`).
//! Every due read queues a named job onto `"Worker"` at the connection's own interval and
//! writes truthful `lastPulledAt` / `lastSuccessfulPullAt` / `lastError` / `lastPullResult`
//! outcomes — never falsely showing a connection as "Working".

use crate::cloud_costs::accounts::{
    keep_accounts, load_account_rows, refresh_account_summary, Finder,
};
use crate::cloud_costs::lane::{run_costs, CostLane};
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_parity::normalize_cloud_provider;
use crate::cloud_reads::aws_read::{
    read_account, AwsReadAsk, CloudReadResult, CLOUD_READ_MAX_DURATION, CLOUD_READ_MAX_REQUESTS,
};
use crate::cloud_reads::resource_sync::{
    self, load_held, resource_budget_warning, SyncResult, SyncStore,
};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use crate::live_clients::{
    test_device_management_connection, LiveCloudConnectionClient, LiveControllerProber,
    CLOUD_CONNECTION_READ_QUEUE, DEVICE_MANAGEMENT_READ_QUEUE, NETWORK_CONTROLLER_READ_QUEUE,
    WORKER_QUEUE_NAME,
};
use crate::state::{CloudConnectionClient, ControllerProber};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_telemetry::cloud_connection_service::ensure_cloud_connection_service;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::finding_alerts::server_url;
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;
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

/// What a cloud connection's read reads with (Node's `CloudConnectionPullRunner` and its
/// `runCosts` lane): the stores its resources and costs are kept in and the metrics ingest
/// its metrics are handed to (`deps.telemetry_importer`), the clouds' clients - or why there
/// are none - and this server's address, for a new account's link.
#[derive(Debug, Clone)]
pub struct CloudReading {
    /// The stores, the metrics ingest, and the budgets checked once the costs are kept.
    pub deps: ExecutorDeps,
    /// The clouds' clients, or why they could not be made.
    pub clouds: Result<Clouds, String>,
    /// This server's address (`HTTP_PROTOCOL` and `HOST`).
    pub base_url: String,
}

impl CloudReading {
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

/// The read state a connection keeps between reads (`pullState`).
fn pull_state_of(row: &sqlx::postgres::PgRow) -> Map<String, Value> {
    row.try_get::<Option<Value>, _>("pullState")
        .ok()
        .flatten()
        .and_then(|state| state.as_object().cloned())
        .unwrap_or_default()
}

/// The connection's costs lane (`CloudConnectionLanes.runCosts`), once its sign-in passed,
/// carrying on from `state`.
#[allow(clippy::too_many_arguments)]
async fn read_costs(
    costs: &CloudReading,
    row: &sqlx::postgres::PgRow,
    mut state: Map<String, Value>,
    connection_id: Uuid,
    project_id: Uuid,
    provider: &str,
    config: Option<&Value>,
    encryption_secret: &str,
    accounts: &[String],
    interval_min: i64,
    now: DateTime<Utc>,
) -> CostsOutcome {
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
    costs: Option<&CloudReading>,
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

    // An AWS account's resources and metrics are read from CloudWatch, and handed to the
    // metrics ingest, as Node's read did (#14927).
    if let Some(reading) = costs {
        if let (Some("aws"), Ok(clouds), Some(importer)) = (
            normalize_cloud_provider(&provider),
            &reading.clouds,
            reading.deps.telemetry_importer.as_ref(),
        ) {
            let connection = ReadConnection {
                row: &row,
                connection_id,
                project_id,
                provider: &provider,
                config: config.as_ref(),
                previous: previous.as_ref(),
                interval_min,
                encryption_secret,
            };
            read_aws_connection(pool, reading, clouds, importer.as_ref(), connection, now).await?;
            return Ok(true);
        }
    }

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
            pull_state_of(&row),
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

/// A connection as its read began.
#[derive(Clone, Copy)]
struct ReadConnection<'a> {
    row: &'a sqlx::postgres::PgRow,
    connection_id: Uuid,
    project_id: Uuid,
    provider: &'a str,
    config: Option<&'a Value>,
    previous: Option<&'a Value>,
    interval_min: i64,
    encryption_secret: &'a str,
}

/// What a project whose plan has no telemetry, or a server that ingests none, is told
/// (`CloudConnectionPullRunner.run`).
pub const READ_NOT_IN_PLAN_MESSAGE: &str =
    "Cloud connections are not part of this project's plan, or telemetry ingestion is turned off.";

/// What a read says when it found more resources than one read adds.
pub const MORE_RESOURCES_WARNING: &str =
    "More resources were found than one read adds: the next read adds the rest.";

/// A read with resources left to add carries on this soon (`CONTINUE_AFTER_MS`).
const CONTINUE_AFTER_MINUTES: i64 = 1;
/// A plan or installation without telemetry is asked again this much later.
const RETRY_AFTER_PLAN_HOURS: i64 = 24;

/// Whether the project may have telemetry read for it (`LlmConnectionPullRunner.isTelemetryAllowed`):
/// not while the server ingests none (`DISABLE_TELEMETRY_INGESTION`), nor for a project of a
/// reseller whose plans have no telemetry features.
async fn telemetry_allowed(pool: &PgPool, deps: &ExecutorDeps, project_id: Uuid) -> bool {
    let disabled = deps
        .env
        .get_non_empty("DISABLE_TELEMETRY_INGESTION")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"));
    if disabled {
        return false;
    }
    let row = sqlx::query(
        r#"SELECT p."resellerId" IS NOT NULL AS "hasReseller",
                  COALESCE(r."enableTelemetryFeatures", FALSE) AS "telemetryFeatures"
           FROM "Project" p
           LEFT JOIN "Reseller" r ON r."_id" = p."resellerId" AND r."deletedAt" IS NULL
           WHERE p."_id" = $1 AND p."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await;
    match row {
        Ok(Some(row)) => {
            !row.try_get::<bool, _>("hasReseller").unwrap_or(false)
                || row.try_get::<bool, _>("telemetryFeatures").unwrap_or(false)
        }
        Ok(None) => false,
        Err(error) => {
            tracing::error!("Cloud connection read: the project's plan could not be read: {error}");
            false
        }
    }
}

/// The live resources a project holds before a read stops creating more
/// (`CLOUD_RESOURCE_AUTO_CREATE_BUDGET`: 0 or more, 0 creating none).
fn auto_create_budget(deps: &ExecutorDeps) -> i64 {
    let mut warnings = Vec::new();
    let budget = deps.env.parse_int(
        "CLOUD_RESOURCE_AUTO_CREATE_BUDGET",
        resource_sync::DEFAULT_AUTO_CREATE_BUDGET,
        Some(0),
        None,
        &mut warnings,
    );
    for warning in warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    budget
}

/// When a connection that just read is read next (`CloudConnectionPullRunner.nextPullAt`): a
/// read that stopped part way carries on within a minute; one that failed waits at least 15
/// minutes, an hour after a refused credential.
fn next_pull_at(
    now: DateTime<Utc>,
    interval_min: i64,
    status: &str,
    failure_kind: Option<&str>,
) -> DateTime<Utc> {
    let minutes = match status {
        "partial" => CONTINUE_AFTER_MINUTES,
        "success" => interval_min.max(1),
        _ => match failure_kind {
            Some("authentication") | Some("permission") => 60,
            _ => interval_min.max(15),
        },
    };
    now + ChronoDuration::minutes(minutes)
}

/// A failure of the read's own stores, as a read's failure says it.
fn store_failure(what: &str, error: impl std::fmt::Display) -> CloudError {
    let mut failure = CloudError::settings(format!("{what}: {error}"));
    failure.kind = FailureKind::Other;
    failure
}

/// What the read found and the connection holds after it.
struct AwsRead {
    read: CloudReadResult,
    synced: SyncResult,
}

/// The read itself: the connection's service, its resources, the account's metrics, the
/// resources kept, and the metrics handed to the ingest. A refused credential, or metrics the
/// ingest would not take, fail it - the read state is then kept as it was, so the next read
/// reads the same window again.
async fn run_aws_read(
    pool: &PgPool,
    reading: &CloudReading,
    clouds: &Clouds,
    importer: &dyn ou_workers::TelemetryImporter,
    connection: ReadConnection<'_>,
    settings: &ConnectionSettings,
    now: DateTime<Utc>,
) -> Result<AwsRead, CloudError> {
    let connection_key = connection.connection_id.to_string();
    let service_name = ensure_cloud_connection_service(pool, &connection_key)
        .await
        .map_err(|error| {
            store_failure(
                "The connection's telemetry service could not be kept",
                error,
            )
        })?
        .unwrap_or_default();
    let linked = load_held(pool, connection.project_id, connection.connection_id)
        .await
        .map_err(|error| store_failure("The connection's resources could not be read", error))?;
    let budget = ReadBudget::new(CLOUD_READ_MAX_REQUESTS, CLOUD_READ_MAX_DURATION);
    let state = pull_state_of(connection.row);
    let read = read_account(AwsReadAsk {
        clouds,
        settings,
        state: &state,
        service_name: &service_name,
        connection_id: &connection_key,
        now,
        budget: &budget,
    })
    .await?;
    // The resources first, so their metrics land on rows with the cloud's names.
    let store = SyncStore {
        pool,
        service: reading.deps.service.as_ref(),
        auto_create_budget: auto_create_budget(&reading.deps),
    };
    let synced = resource_sync::sync(
        &store,
        connection.project_id,
        connection.connection_id,
        &linked,
        &read.resources,
        &read.reported,
        &read.completely_listed_accounts,
    )
    .await
    .map_err(|error| store_failure("The connection's resources could not be kept", error))?;
    for payload in &read.payloads {
        importer
            .import_metrics(connection.project_id, &connection_key, payload)
            .await
            .map_err(|error| store_failure("The metrics could not be written", error))?;
    }
    Ok(AwsRead { read, synced })
}

/// Reads one AWS connection (Node's `CloudConnectionPullRunner.run`): the account's resources
/// and key metrics from CloudWatch, kept and handed to the metrics ingest, then its costs,
/// and records the outcome - when it read, what it found, the error, where it got to and when
/// it reads next.
async fn read_aws_connection(
    pool: &PgPool,
    reading: &CloudReading,
    clouds: &Clouds,
    importer: &dyn ou_workers::TelemetryImporter,
    connection: ReadConnection<'_>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let started = Instant::now();
    if !telemetry_allowed(pool, &reading.deps, connection.project_id).await {
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "lastPulledAt" = $2, "lastError" = $3, "nextPullAt" = $4, "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection.connection_id)
        .bind(now)
        .bind(READ_NOT_IN_PLAN_MESSAGE)
        .bind(now + ChronoDuration::hours(RETRY_AFTER_PLAN_HOURS))
        .execute(pool)
        .await?;
        return Ok(());
    }
    let secrets_text: Option<String> = connection.row.try_get("secretsText").unwrap_or(None);
    let previous_secret = reading.deps.env.previous_encryption_secret();
    let outcome = match ConnectionSettings::from_row(
        connection.project_id,
        connection.connection_id,
        connection.provider,
        connection.config,
        secrets_text.as_deref().unwrap_or(""),
        connection.encryption_secret,
        previous_secret.as_deref(),
    ) {
        Ok(settings) => {
            run_aws_read(pool, reading, clouds, importer, connection, &settings, now).await
        }
        Err(error) => Err(error),
    };
    let AwsRead { read, synced } = match outcome {
        Ok(read) => read,
        Err(error) => {
            let kind = failure_kind_word(error.kind);
            record_failed_read(pool, connection, &error.message, kind, started, now).await?;
            return Ok(());
        }
    };

    keep_read_accounts(pool, reading, connection, &read, &synced, now).await;

    let mut warnings = read.warnings.clone();
    if synced.has_more {
        warnings.push(MORE_RESOURCES_WARNING.to_string());
    }
    if synced.budget_reached {
        warnings.push(resource_budget_warning(auto_create_budget(&reading.deps)));
    }

    // What the accounts cost, on its own slower beat, once the accounts are known.
    let costs = read_costs(
        reading,
        connection.row,
        read.next_state.clone(),
        connection.connection_id,
        connection.project_id,
        connection.provider,
        connection.config,
        connection.encryption_secret,
        &read.accounts,
        connection.interval_min,
        now,
    )
    .await;
    let state = match costs {
        CostsOutcome::Read {
            warnings: lane_warnings,
            state,
        } => {
            warnings.extend(lane_warnings);
            state
        }
        CostsOutcome::Refused(error) => {
            let kind = failure_kind_word(error.kind);
            record_failed_read(pool, connection, &error.message, kind, started, now).await?;
            return Ok(());
        }
    };

    let status = if read.complete && !synced.has_more {
        "success"
    } else {
        "partial"
    };
    warnings.truncate(SUMMARY_WARNINGS);
    let summary = json!({
        "status": status,
        "accounts": read.accounts,
        "resourceCount": synced.resource_count,
        "resourceTypes": synced.resource_types_json(),
        "regions": synced.regions_json(),
        "newResources": synced.new_resources,
        "archivedResources": synced.archived_resources,
        "pointsWritten": read.points_written,
        "changesRecorded": 0,
        "requestCount": read.request_count,
        "warnings": warnings,
        "durationMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "finishedAt": iso(Utc::now()),
    });
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "lastPulledAt" = $2,
               "lastSuccessfulPullAt" = $2,
               "lastError" = NULL,
               "lastPullResult" = $3,
               "nextPullAt" = $4,
               "pullState" = $5,
               "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection.connection_id)
    .bind(now)
    .bind(summary)
    .bind(next_pull_at(now, connection.interval_min, status, None))
    .bind(Value::Object(state))
    .execute(pool)
    .await?;
    Ok(())
}

/// The connection's accounts, kept on every read (`CloudConnectionLanes.keepAccounts`): one row
/// for each account the read reached, and each one's resources counted again when the read
/// added or archived any. Never fails the read: what cannot be kept is logged.
async fn keep_read_accounts(
    pool: &PgPool,
    reading: &CloudReading,
    connection: ReadConnection<'_>,
    read: &CloudReadResult,
    synced: &SyncResult,
    now: DateTime<Utc>,
) {
    let name: String = connection
        .row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let finder = Finder {
        project_id: connection.project_id,
        connection_id: connection.connection_id,
        connection_name: &name,
        provider: "aws",
        base_url: &reading.base_url,
    };
    let kept = keep_accounts(pool, &finder, &read.accounts, &BTreeMap::new(), now).await;
    if synced.new_resources == 0 && synced.archived_resources == 0 {
        return;
    }
    let rows = match load_account_rows(pool, connection.project_id, "aws").await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "Cloud connection {}: its accounts could not be read: {error}",
                connection.connection_id
            );
            return;
        }
    };
    for account_id in &kept {
        let Some(row) = rows.get(&account_id.to_lowercase()) else {
            continue;
        };
        if let Err(error) =
            refresh_account_summary(pool, connection.project_id, "aws", row.id, &row.account_id)
                .await
        {
            tracing::error!(
                "Cloud connection {}: account {account_id}'s resources could not be counted: {error}",
                connection.connection_id
            );
        }
    }
}

/// A read that failed: what the connection held before stays on its list, the status says it
/// failed, and its read state is left as it was.
async fn record_failed_read(
    pool: &PgPool,
    connection: ReadConnection<'_>,
    message: &str,
    failure_kind: &str,
    started: Instant,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let held = |key: &str| {
        connection
            .previous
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
        "failureKind": failure_kind,
        "durationMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "finishedAt": iso(Utc::now()),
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
    .bind(connection.connection_id)
    .bind(now)
    .bind(message)
    .bind(summary)
    .bind(next_pull_at(
        now,
        connection.interval_min,
        "failed",
        Some(failure_kind),
    ))
    .execute(pool)
    .await?;
    Ok(())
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
    /// What a cloud connection's read reads with.
    costs: CloudReading,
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
    let exec: Arc<dyn DomainJobExecutor> = Arc::new(ConnectionReadsExecutor {
        deps: deps.clone(),
        costs: CloudReading::of(deps),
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
