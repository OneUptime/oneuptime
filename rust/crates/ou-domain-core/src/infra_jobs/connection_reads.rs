//! Live scheduler and single-connection reader executors for Cloud, Meraki (Network
//! Controller), Device Management (MDM), and Azure Event Hubs connections (`#14467` Finding 1).
//!
//! Overrides the placeholder sweeps in `ou-workers/src/executors/domain_sweeps.rs` and
//! `domain_jobs.rs` via `infra_jobs::register_executors` (which runs after `ou-workers`).
//! Every due read queues a named job onto `"Worker"` at the connection's own interval and
//! writes truthful `lastPulledAt` / `lastSuccessfulPullAt` / `lastError` / `lastPullResult`
//! outcomes — never falsely showing a connection as "Working".

use crate::cloud_costs::accounts::{
    keep_accounts_listed, load_account_rows, refresh_account_summary, Finder,
};
use crate::cloud_costs::lane::{run_costs, CostLane};
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_costs::savings::{run_savings, CLOUD_SAVINGS_MAX_DURATION};
use crate::cloud_parity::{normalize_cloud_provider, read_cloud_added_metrics, CloudAddedMetric};
use crate::cloud_reads::aws_read::{
    read_aws, AwsReadAsk, CloudReadResult, CLOUD_READ_MAX_DURATION, CLOUD_READ_MAX_REQUESTS,
};
use crate::cloud_reads::azure_read::{is_read_type, load_known, read_subscriptions, AzureReadAsk};
use crate::cloud_reads::changes::ChangeSink;
use crate::cloud_reads::collector_queues::{
    find_collector_queues, split_messaging_metric_names, without_collector_queues, CollectorQueues,
    COLLECTOR_QUEUES_UNKNOWN_WARNING, COLLECTOR_QUEUE_LOOKBACK_MS,
};
use crate::cloud_reads::gcp_read::{read_projects, GcpReadAsk};
use crate::cloud_reads::lanes::{
    lane_duration, run_changes_with_audit, run_inventory, CloudAuditSink, InventoryLaneOutcome,
    LaneAsk, CLOUD_READ_DEADLINE,
};
use crate::cloud_reads::readings;
use crate::cloud_reads::resource_sync::{self, load_held, resource_budget_warning, SyncResult};
use crate::cloud_reads::streamed::{streamed_metric_keys, without_streamed_metrics};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use crate::cloud_streams::event_hubs::TlsKafkaConnector;
use crate::cloud_streams::reader::{read_azure, StreamAdmission, StreamReadDeps};
use crate::device_management::check_ins::{record_connection_reads, ReadConnection, ReadWent};
use crate::device_management::device::Provider;
use crate::device_management::runner::{FleetOutcome, FleetReader};
use crate::device_management::settings;
use crate::device_management::sync::Owner;
use crate::device_management::transport::Guarded;
use crate::live_clients::{
    connection_read_job, LiveCloudConnectionClient, CLOUD_CONNECTION_READ_QUEUE,
    DEVICE_MANAGEMENT_READ_QUEUE, NETWORK_CONTROLLER_READ_QUEUE, WORKER_QUEUE_NAME,
};
use crate::network_controller::runner::{
    is_telemetry_allowed, ControllerReader, ReadOutcome, DEFAULT_READ_INTERVAL,
};
use crate::state::CloudConnectionClient;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, SubsecRound, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_runtime::app_metrics::access::CONNECTION_READ_DUE_UNCLAIMED;
use ou_telemetry::aws_stream_stack::{aws_stream_coverage, AwsStreamCoverage};
use ou_telemetry::cloud_connection_service::ensure_cloud_connection_service;
use ou_telemetry::cloud_stream_readings::{
    load as load_streamed_readings, LoadedStreamedReadings, ValkeyStreamReadingsStore,
};
use ou_telemetry::discovery::cloud_app_resource::link_platform_resources_safely;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::finding_alerts::server_url;
use ou_workers::executors::support::failed;
use ou_workers::queues::QueueName;
use ou_workers::{ExecutorDeps, PgQueueBackend, WorkerQueueBackend};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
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

/// The most due connections read, and claimed in one statement, at a time
/// (`DUE_CONNECTION_READS_BATCH_SIZE`).
pub const DUE_CONNECTION_READS_BATCH_SIZE: i64 = 500;

/// Claims stop while the Worker queue has this many jobs waiting, as its backlog counts them
/// (`DUE_CONNECTION_READS_MAX_WORKER_BACKLOG`): the workers are behind already, and a read
/// queued now would only wait behind the others - and in front of every other job of the
/// queue. Far above what a healthy queue holds, so it does not hold back the reads of a queue
/// that keeps up.
pub const DUE_CONNECTION_READS_MAX_WORKER_BACKLOG: i64 = 1000;

/// The minutes between two reads of a connection whose interval reads as none, and the least a
/// claim moves a read on (`DUE_CONNECTION_READS_FALLBACK_INTERVAL_IN_MINUTES`): a claim that
/// left a connection due would be claimed again by the same tick.
pub const DUE_CONNECTION_READS_FALLBACK_INTERVAL_IN_MINUTES: i64 = 15;

/// The schedulers' kinds of connection, as the metric of what each tick left due names them
/// (`DueConnectionReadKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DueConnectionReadKind {
    /// Cloud accounts (`CloudConnectionScheduler`).
    Cloud,
    /// Network controllers (`NetworkControllerScheduler`).
    NetworkController,
    /// Device managers (`DeviceManagementScheduler`).
    DeviceManagement,
}

impl DueConnectionReadKind {
    /// The kind as the metric names it (`connection.kind`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::NetworkController => "network_controller",
            Self::DeviceManagement => "device_management",
        }
    }
}

/// Why a tick stopped claiming (`DueConnectionReadsStop`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DueConnectionReadsStop {
    /// No due connection is left.
    #[default]
    Done,
    /// The Worker queue is behind ([`DUE_CONNECTION_READS_MAX_WORKER_BACKLOG`]), or its backlog
    /// could not be read and one batch was claimed.
    Backlog,
    /// The tick's deadline passed.
    Deadline,
    /// Another claim took every connection of a batch.
    Contended,
    /// The database or the queue failed; said in the log.
    Error,
}

impl DueConnectionReadsStop {
    /// The reason as the metric names it (`reason`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Backlog => "backlog",
            Self::Deadline => "deadline",
            Self::Contended => "contended",
            Self::Error => "error",
        }
    }
}

/// The connections of a kind that a scheduler reads, and the job that reads one
/// (`DueConnectionReadsOptions`).
#[derive(Debug, Clone, Copy)]
pub struct DueConnectionReads<'a> {
    /// Their kind.
    pub kind: DueConnectionReadKind,
    /// What they are called in a log line: "Cloud connections".
    pub label: &'a str,
    /// Their table.
    pub table: &'a str,
    /// The queue job that reads one.
    pub job_name: &'a str,
    /// The field of the job's data that names the connection.
    pub id_field: &'a str,
    /// The minutes between two reads of a connection that names no interval of its own.
    pub default_interval_min: i64,
}

/// The cloud accounts read on a schedule (`CloudConnectionScheduler`).
pub const CLOUD_DUE_READS: DueConnectionReads<'static> = DueConnectionReads {
    kind: DueConnectionReadKind::Cloud,
    label: "Cloud connections",
    table: "CloudConnection",
    job_name: CLOUD_READ_ONE_JOB,
    id_field: "cloudConnectionId",
    default_interval_min: 10,
};

/// The network controllers read on a schedule (`NetworkControllerScheduler`).
pub const CONTROLLER_DUE_READS: DueConnectionReads<'static> = DueConnectionReads {
    kind: DueConnectionReadKind::NetworkController,
    label: "Network controller connections",
    table: "NetworkControllerConnection",
    job_name: CONTROLLER_READ_ONE_JOB,
    id_field: "networkControllerConnectionId",
    default_interval_min: DEFAULT_READ_INTERVAL,
};

/// The device managers read on a schedule (`DeviceManagementScheduler`).
pub const FLEET_DUE_READS: DueConnectionReads<'static> = DueConnectionReads {
    kind: DueConnectionReadKind::DeviceManagement,
    label: "Device management connections",
    table: "DeviceManagementConnection",
    job_name: MDM_READ_ONE_JOB,
    id_field: "deviceManagementConnectionId",
    default_interval_min: settings::DEFAULT_READ_INTERVAL,
};

/// What a tick did (`DueConnectionReadsTick`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DueConnectionReadsTick {
    /// How many it claimed: their next read moved on.
    pub claimed: u64,
    /// How many of those it queued.
    pub queued: u64,
    /// Why it stopped claiming.
    pub stopped_because: DueConnectionReadsStop,
}

/// One due connection, and the next read its claim gives it.
#[derive(Debug, Clone)]
struct PlannedClaim {
    id: Uuid,
    project_id: Uuid,
    /// Its next read as it was before the claim; `None` for one never set.
    previous: Option<DateTime<Utc>>,
    claimed_until: DateTime<Utc>,
}

/// The next read a claim gives a connection (`DueConnectionReads.claimedUntil`): one interval on
/// from now, none under a minute, to the millisecond as Node kept it.
fn claimed_until(now: DateTime<Utc>, interval_min: i64) -> DateTime<Utc> {
    (now + ChronoDuration::minutes(interval_min.max(1))).trunc_subsecs(3)
}

/// Whether `table` may be named in a claim statement: an unquoted identifier's letters.
fn is_table_name(table: &str) -> bool {
    let mut characters = table.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Claims the connections of `reads` whose read is due and queues the job that reads each, as
/// Node's `DueConnectionReads.claimAndQueue` did. Due is enabled, not deleted, and next read in
/// the past or never set. A tick takes them in batches of up to
/// [`DUE_CONNECTION_READS_BATCH_SIZE`], most overdue first and those never set before any other:
///
/// 1. it reads a batch of due connections, with what their interval is worked out from;
/// 2. it claims them in one statement: each one's next read moves on by its own interval,
///    locked `FOR NO KEY UPDATE SKIP LOCKED` and checked again for being due, so a claim never
///    waits for a row another writer holds and two ticks never claim one connection;
/// 3. it queues the read of each one it claimed, in one statement; a connection whose read
///    could not be queued is handed back, due again.
///
/// It goes on until no due connection is left, `deadline` passes, another claim took a whole
/// batch, or the Worker queue of `queue` holds [`DUE_CONNECTION_READS_MAX_WORKER_BACKLOG`] jobs
/// waiting - a batch is cut to the room left, and a backlog that cannot be read lets one batch
/// through. What is still due waits in the database, in its order, for the next minute, and is
/// recorded on `oneuptime.connection_read.due_unclaimed`. A failure to read the due connections
/// is the caller's.
pub async fn enqueue_due_connection_reads(
    pool: &PgPool,
    queue: &dyn WorkerQueueBackend,
    reads: &DueConnectionReads<'_>,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<DueConnectionReadsTick, sqlx::Error> {
    if !is_table_name(reads.table) {
        return Err(sqlx::Error::Protocol(format!(
            "Not a table name: {}",
            reads.table
        )));
    }
    if let Err(err) = PgJobQueue::new(pool.clone()).ensure_schema().await {
        tracing::warn!(
            "Could not ensure ou_jobs schema for {}: {err}",
            reads.job_name
        );
    }
    let mut tick = DueConnectionReadsTick::default();
    // The Worker queue's backlog could not be read: one batch, then stop.
    let mut is_backlog_unknown = false;
    loop {
        // Ended, or past the time it ends at: the worker's timer may not have ended it yet.
        if deadline.has_passed() || deadline.remaining_ms(Utc::now()) == Some(0) {
            tick.stopped_because = DueConnectionReadsStop::Deadline;
            break;
        }
        if is_backlog_unknown {
            tick.stopped_because = DueConnectionReadsStop::Backlog;
            break;
        }
        let room = room_in_worker_queue(queue).await;
        match room {
            None => is_backlog_unknown = true,
            Some(room) if room <= 0 => {
                tick.stopped_because = DueConnectionReadsStop::Backlog;
                break;
            }
            Some(_) => {}
        }
        let limit = room.map_or(DUE_CONNECTION_READS_BATCH_SIZE, |room| {
            room.min(DUE_CONNECTION_READS_BATCH_SIZE)
        });

        let due = match read_due(pool, reads, limit, now).await {
            Ok(due) => due,
            Err(error) => {
                tracing::error!(
                    "{}: the ones due for a read could not be read: {error}",
                    reads.label
                );
                return Err(error);
            }
        };

        let mut claimed_ids = std::collections::HashSet::new();
        if !due.is_empty() {
            match claim(pool, reads.table, &due, now).await {
                Ok(ids) => claimed_ids = ids,
                Err(error) => {
                    // Still due: the next tick claims them.
                    tracing::error!(
                        "{}: {} due for a read could not be claimed; they are claimed next minute: {error}",
                        reads.label,
                        due.len()
                    );
                    tick.stopped_because = DueConnectionReadsStop::Error;
                    break;
                }
            }
        }
        let claimed: Vec<&PlannedClaim> = due
            .iter()
            .filter(|planned| claimed_ids.contains(&planned.id))
            .collect();
        tick.claimed += u64::try_from(claimed.len()).unwrap_or(u64::MAX);

        if !claimed.is_empty() {
            let jobs: Vec<EnqueueJob> = claimed
                .iter()
                .map(|planned| {
                    connection_read_job(
                        reads.job_name,
                        reads.id_field,
                        &planned.id.to_string(),
                        &planned.project_id.to_string(),
                    )
                })
                .collect();
            if let Err(error) = queue.enqueue_all(&jobs).await {
                tracing::error!(
                    "{}: {} claimed for a read could not be queued; they are claimed again next minute: {error}",
                    reads.label,
                    claimed.len()
                );
                if let Err(release_error) = release(pool, reads.table, &claimed).await {
                    // They wait for the next read their claim gave them.
                    tracing::error!(
                        "{}: {} claimed for a read that could not be queued could not be handed back; they are read when their claim runs out: {release_error}",
                        reads.label,
                        claimed.len()
                    );
                }
                tick.stopped_because = DueConnectionReadsStop::Error;
                break;
            }
            tick.queued += u64::try_from(claimed.len()).unwrap_or(u64::MAX);
        }

        if i64::try_from(due.len()).unwrap_or(i64::MAX) < limit {
            tick.stopped_because = DueConnectionReadsStop::Done;
            break;
        }
        if claimed.is_empty() {
            tick.stopped_because = DueConnectionReadsStop::Contended;
            break;
        }
    }
    record_left_due(pool, reads, &tick, now).await;
    Ok(tick)
}

/// How many more jobs the Worker queue takes before claims stop, or `None` when its backlog
/// could not be read.
async fn room_in_worker_queue(queue: &dyn WorkerQueueBackend) -> Option<i64> {
    match queue.backlog_size(QueueName::Worker).await {
        Ok(backlog) => Some(
            DUE_CONNECTION_READS_MAX_WORKER_BACKLOG
                .saturating_sub(i64::try_from(backlog).unwrap_or(i64::MAX)),
        ),
        Err(error) => {
            tracing::warn!(
                "The Worker queue's backlog could not be read; one batch of due connection reads is claimed this minute: {error}"
            );
            None
        }
    }
}

/// What makes a connection of `table` due for a read at `$1`.
fn due_condition() -> &'static str {
    r#""deletedAt" IS NULL AND "isEnabled" = TRUE AND ("nextPullAt" IS NULL OR "nextPullAt" <= $1)"#
}

/// Up to `limit` due connections, most overdue first and those never set before any other, then
/// by id, so two reads of one state come in one order; each with the next read its claim gives
/// it.
async fn read_due(
    pool: &PgPool,
    reads: &DueConnectionReads<'_>,
    limit: i64,
    now: DateTime<Utc>,
) -> Result<Vec<PlannedClaim>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "_id", "projectId", "provider", "config", "nextPullAt"
           FROM "{}"
           WHERE {}
           ORDER BY "nextPullAt" ASC NULLS FIRST, "_id" ASC
           LIMIT $2"#,
        reads.table,
        due_condition()
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(now)
        .bind(limit)
        .fetch_all(pool)
        .await?;
    let mut due = Vec::with_capacity(rows.len());
    for row in rows {
        let provider: String = row.try_get("provider").unwrap_or_default();
        let config: Option<Value> = row.try_get("config").unwrap_or(None);
        let interval_min = configured_read_interval_minutes(
            &provider,
            config.as_ref(),
            reads.default_interval_min,
        );
        due.push(PlannedClaim {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            previous: row.try_get("nextPullAt")?,
            claimed_until: claimed_until(now, interval_min),
        });
    }
    Ok(due)
}

/// Claims what a batch planned, in one statement (`DueConnectionReads.getClaimStatement`): the
/// ids of the connections it claimed. A row is claimed only while it is still due, and one
/// another writer holds is skipped, not waited for; `FOR NO KEY UPDATE`, so the foreign key
/// checks of the rows a running read writes, which name the connection, do not wait for it.
async fn claim(
    pool: &PgPool,
    table: &str,
    planned: &[PlannedClaim],
    now: DateTime<Utc>,
) -> Result<std::collections::HashSet<Uuid>, sqlx::Error> {
    let sql = format!(
        r#"WITH "planned" AS (
             SELECT "planned"."id", "planned"."claimedUntil"
             FROM unnest($1::uuid[], $2::timestamptz[]) AS "planned"("id", "claimedUntil")
           ),
           "due" AS (
             SELECT c."_id" AS "_id", "planned"."claimedUntil" AS "claimedUntil"
             FROM "{table}" AS c
             INNER JOIN "planned" ON "planned"."id" = c."_id"
             WHERE c."deletedAt" IS NULL
               AND c."isEnabled" = true
               AND (c."nextPullAt" IS NULL OR c."nextPullAt" <= $3::timestamptz)
             FOR NO KEY UPDATE OF c SKIP LOCKED
           ),
           "claimed" AS (
             UPDATE "{table}" AS c
             SET "nextPullAt" = "due"."claimedUntil"
             FROM "due"
             WHERE c."_id" = "due"."_id"
             RETURNING c."_id" AS "_id"
           )
           SELECT "_id" FROM "claimed""#
    );
    let ids: Vec<Uuid> = planned.iter().map(|claim| claim.id).collect();
    let until: Vec<DateTime<Utc>> = planned.iter().map(|claim| claim.claimed_until).collect();
    let claimed: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(&ids)
        .bind(&until)
        .bind(now)
        .fetch_all(pool)
        .await?;
    Ok(claimed.into_iter().collect())
}

/// Hands back claims whose reads could not be queued (`DueConnectionReads.getReleaseStatement`):
/// each connection's next read goes back to what it was, so the next tick claims it again -
/// unless something moved it on since.
async fn release(pool: &PgPool, table: &str, claims: &[&PlannedClaim]) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"UPDATE "{table}" AS c
           SET "nextPullAt" = "claim"."previous"
           FROM unnest($1::uuid[], $2::timestamptz[], $3::timestamptz[])
             AS "claim"("id", "claimedUntil", "previous")
           WHERE c."_id" = "claim"."id"
             AND c."nextPullAt" = "claim"."claimedUntil""#
    );
    let ids: Vec<Uuid> = claims.iter().map(|claim| claim.id).collect();
    let until: Vec<DateTime<Utc>> = claims.iter().map(|claim| claim.claimed_until).collect();
    let previous: Vec<Option<DateTime<Utc>>> = claims.iter().map(|claim| claim.previous).collect();
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&ids)
        .bind(&until)
        .bind(&previous)
        .execute(pool)
        .await?;
    Ok(())
}

/// What a tick that stopped left due (`DueConnectionReads.recordLeftDue`): logged when it stopped
/// early, with how many, and recorded on `oneuptime.connection_read.due_unclaimed` - 0 for a tick
/// that left none due. A tick that stopped on a failure said so already, and records nothing.
async fn record_left_due(
    pool: &PgPool,
    reads: &DueConnectionReads<'_>,
    tick: &DueConnectionReadsTick,
    now: DateTime<Utc>,
) {
    let stopped = tick.stopped_because;
    if stopped == DueConnectionReadsStop::Error {
        return;
    }
    let mut left_due = Some(0_i64);
    if matches!(
        stopped,
        DueConnectionReadsStop::Backlog | DueConnectionReadsStop::Deadline
    ) {
        let sql = format!(
            r#"SELECT COUNT(*) FROM "{}" WHERE {}"#,
            reads.table,
            due_condition()
        );
        left_due = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql))
            .bind(now)
            .fetch_one(pool)
            .await
            .ok();
        let why = if stopped == DueConnectionReadsStop::Backlog {
            format!(
                "the Worker queue has {DUE_CONNECTION_READS_MAX_WORKER_BACKLOG} or more jobs waiting, or its backlog could not be read"
            )
        } else {
            "this minute's claims ran out of time".to_string()
        };
        tracing::warn!(
            "{}: {} due for a read wait for the next minute: {why}. {} were queued this minute.",
            reads.label,
            left_due.map_or_else(|| "those".to_string(), |count| count.to_string()),
            tick.queued
        );
    }
    let Some(left_due) = left_due else {
        return;
    };
    #[allow(clippy::cast_precision_loss)]
    CONNECTION_READ_DUE_UNCLAIMED.record(
        left_due as f64,
        &[
            ("connection.kind", reads.kind.as_str()),
            ("reason", stopped.as_str()),
        ],
    );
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
            clouds: Clouds::new(Arc::clone(&deps.env))
                .map(|clouds| clouds.with_cache(Arc::clone(&deps.cache))),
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
/// carrying on from `state`, and then its ways to spend less (`runSavings`) - in the time left
/// before `deadline`, when the read has one.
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
    deadline: Option<Instant>,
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
    let mut warnings = match run_costs(&lane, &mut state, now).await {
        Ok(outcome) => outcome.warnings,
        Err(error) => return CostsOutcome::Refused(error),
    };
    // The ways to spend less, once a day, once the accounts have their rows.
    let duration = match deadline {
        Some(deadline) => lane_duration(CLOUD_SAVINGS_MAX_DURATION, deadline, Instant::now()),
        None => Some(CLOUD_SAVINGS_MAX_DURATION),
    };
    match run_savings(&lane, &mut state, now, duration).await {
        Ok(outcome) => warnings.extend(outcome.warnings),
        Err(error) => return CostsOutcome::Refused(error),
    }
    CostsOutcome::Read { warnings, state }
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
    read_single_cloud_connection_with_audit(
        pool,
        connection_id,
        encryption_secret,
        probe_override_url,
        costs,
        None,
        now,
    )
    .await
}

/// Reads a single `CloudConnection`, handing its accounts' audit records to `audit` while the
/// project's Cloud audit logs are on (`CloudAuditSecurityEvents`).
pub async fn read_single_cloud_connection_with_audit(
    pool: &PgPool,
    connection_id: Uuid,
    encryption_secret: &str,
    probe_override_url: Option<&str>,
    costs: Option<&CloudReading>,
    audit: Option<&dyn CloudAuditSink>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "provider", "config", "isEnabled",
                  "secrets"::text AS "secretsText", "pullState", "lastPullResult",
                  "addedMetrics", "streamKeyCreatedAt", "streamSummary"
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

    // An AWS account's resources and metrics are read from CloudWatch, an Azure connection's
    // from Resource Manager and Azure Monitor, and a Google Cloud connection's from Cloud
    // Monitoring, and handed to the metrics ingest, as Node's read did (#14927).
    if let Some(reading) = costs {
        if let (Some("aws" | "azure" | "gcp"), Ok(clouds), Some(importer)) = (
            normalize_cloud_provider(&provider),
            &reading.clouds,
            reading.deps.telemetry_importer.as_ref(),
        ) {
            let connection = CloudReadConnection {
                row: &row,
                connection_id,
                project_id,
                provider: &provider,
                config: config.as_ref(),
                previous: previous.as_ref(),
                interval_min,
                encryption_secret,
            };
            read_resources_connection(
                pool,
                reading,
                clouds,
                importer.as_ref(),
                audit,
                connection,
                now,
            )
            .await?;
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
        // The accounts the sign-in reached, as Node's read kept them for its lanes. A read of
        // resources keeps its own (an organization's: every account of it).
        let mut read_state = pull_state_of(&row);
        if !accounts.is_empty() {
            read_state.insert("accounts".to_string(), json!(accounts));
        }
        match read_costs(
            costs,
            &row,
            read_state,
            connection_id,
            project_id,
            &provider,
            config.as_ref(),
            encryption_secret,
            &accounts,
            interval_min,
            now,
            None,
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
        // The project's apps tied to the cloud resources they run as again, as after every read
        // (#10407). Never fails the read.
        link_platform_resources_safely(pool, project_id, None).await;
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
struct CloudReadConnection<'a> {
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

/// What a read keeps reading of a deprecated metric for what still reads it
/// (`CloudConnectionPullRunner.findRetiredReads`): none for a provider that reads neither; a
/// lookup that fails reads none this time, and is logged - the read itself goes on.
async fn find_retired_reads(
    pool: &PgPool,
    project_id: Uuid,
    provider: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<CloudAddedMetric> {
    match crate::retired_cloud_metrics::project_reads::shared()
        .find(pool, project_id, provider, now)
        .await
    {
        Ok(reads) => reads,
        Err(error) => {
            tracing::error!(
                "CloudConnectionPullRunner: could not tell which deprecated metrics project {project_id} still reads: {error}"
            );
            Vec::new()
        }
    }
}

/// The queues and topics a collector delivered lately, of the Service Bus and Event Hubs
/// metrics a read split per queue (`CloudConnectionPullRunner.findCollectorQueues`): none when it
/// split none, and nothing is looked up. A lookup that fails leaves nothing out, and says so - a
/// queue counted twice for one read, never one missing.
async fn find_read_collector_queues(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    payloads: &[Value],
    now: DateTime<Utc>,
) -> (CollectorQueues, Option<String>) {
    let names = split_messaging_metric_names(payloads);
    if names.is_empty() {
        return (CollectorQueues::default(), None);
    }
    let since = now - ChronoDuration::milliseconds(COLLECTOR_QUEUE_LOOKBACK_MS);
    let found = match clickhouse {
        Some(clickhouse) => find_collector_queues(clickhouse, project_id, &names, since, now)
            .await
            .map_err(|error| error.to_string()),
        None => Err("this server has no telemetry store".to_string()),
    };
    match found {
        Ok(queues) => (queues, None),
        Err(error) => {
            tracing::error!(
                "Cloud connection read: the queues a collector reads could not be looked up: {error}"
            );
            (
                CollectorQueues::default(),
                Some(COLLECTOR_QUEUES_UNKNOWN_WARNING.to_string()),
            )
        }
    }
}

/// The read itself: the connection's service, its resources, the account's metrics, the
/// resources kept, and the metrics handed to the ingest. A refused credential, or metrics the
/// ingest would not take, fail it - the read state is then kept as it was, so the next read
/// reads the same window again.
#[allow(clippy::too_many_arguments)]
async fn run_aws_read(
    pool: &PgPool,
    clouds: &Clouds,
    clickhouse: Option<&ClickHouseClient>,
    valkey: Option<&ValkeyCacheBackend>,
    importer: &dyn ou_workers::TelemetryImporter,
    connection: CloudReadConnection<'_>,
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
    let provider = normalize_cloud_provider(connection.provider);
    // What this connection's streams delivered lately (only while the connection streams).
    let streams = connection
        .row
        .try_get::<Option<DateTime<Utc>>, _>("streamKeyCreatedAt")
        .ok()
        .flatten()
        .is_some();
    let stream_summary = if streams {
        connection
            .row
            .try_get::<Option<Value>, _>("streamSummary")
            .ok()
            .flatten()
    } else {
        None
    };
    let aws_coverage: AwsStreamCoverage = if provider == Some("aws") && streams {
        aws_stream_coverage(stream_summary.as_ref(), now)
    } else {
        AwsStreamCoverage::new()
    };
    // For a streaming AWS account, load its settled five-minute readings and fresh sources from
    // Valkey (`CloudStreamReadings.load`) so health metrics are judged from the stream when fresh
    // and fall back to CloudWatch (with a warning) when not.
    let aws_streamed: Option<LoadedStreamedReadings> =
        if provider == Some("aws") && !aws_coverage.is_empty() {
            Some(match valkey {
                Some(valkey) => {
                    let store = ValkeyStreamReadingsStore::new(valkey.client().clone());
                    load_streamed_readings(&store, &connection_key, now).await
                }
                None => LoadedStreamedReadings::default(),
            })
        } else {
            None
        };
    // What people added to the reads, beyond the key metrics - and a deprecated metric a monitor
    // or a chart of the project still reads, of the resources it reads, as an addition of its
    // own until it is moved (`CloudRetiredMetricReads`, #9739's gap).
    let mut added_metrics = read_cloud_added_metrics(
        connection
            .row
            .try_get::<Option<Value>, _>("addedMetrics")
            .ok()
            .flatten()
            .as_ref(),
    );
    added_metrics.extend(find_retired_reads(pool, connection.project_id, provider, now).await);
    let mut read = if provider == Some("gcp") {
        read_projects(GcpReadAsk {
            clouds,
            settings,
            state: &state,
            service_name: &service_name,
            connection_id: &connection_key,
            now,
            budget: &budget,
            added_metrics: &added_metrics,
        })
        .await?
    } else if provider == Some("azure") {
        let known = load_known(pool, connection.project_id, connection.connection_id)
            .await
            .map_err(|error| {
                store_failure("The connection's resources could not be read", error)
            })?;
        read_subscriptions(AzureReadAsk {
            clouds,
            settings,
            state: &state,
            known: &known,
            service_name: &service_name,
            connection_id: &connection_key,
            now,
            budget: &budget,
            added_metrics: &added_metrics,
        })
        .await?
    } else {
        read_aws(AwsReadAsk {
            clouds,
            settings,
            state: &state,
            service_name: &service_name,
            connection_id: &connection_key,
            now,
            budget: &budget,
            added_metrics: &added_metrics,
            aws_stream_coverage: (!aws_coverage.is_empty()).then_some(&aws_coverage),
            aws_streamed_reading_sources: aws_streamed.as_ref().map(|loaded| &loaded.fresh_sources),
        })
        .await?
    };
    // The resources first, so their metrics land on rows with the cloud's names. An Azure read
    // lists the types it reads metrics of: what the inventory alone keeps is the inventory's.
    let lists_type = |resource_type: &str| provider != Some("azure") || is_read_type(resource_type);
    let synced = resource_sync::sync(
        pool,
        connection.project_id,
        connection.connection_id,
        &linked,
        &read.resources,
        &read.reported,
        &read.completely_listed_accounts,
        &lists_type,
    )
    .await
    .map_err(|error| store_failure("The connection's resources could not be kept", error))?;
    // What a stream delivered lately is the stream's to write (`CloudStreamedMetrics`): the
    // read leaves out the datapoints an AWS metric stream or Azure connection's event hubs write
    // in its place, and keeps them for the resources' readings below.
    let streamed_keys = if streams {
        streamed_metric_keys(stream_summary.as_ref(), now)
    } else {
        HashSet::new()
    };
    let mut points_left_to_streams: usize = 0;
    // A queue or topic a collector delivered lately is the collector's (`CloudCollectorQueues`):
    // the read leaves its series out of what it writes, per queue and per metric, and keeps them
    // for the resources' readings below.
    let collector =
        find_read_collector_queues(clickhouse, connection.project_id, &read.payloads, now).await;
    if let Some(warning) = &collector.1 {
        read.warnings.push(warning.clone());
    }
    let mut points_left_to_collectors: usize = 0;
    for payload in &read.payloads {
        let (to_write, left_out) = without_streamed_metrics(payload, &streamed_keys, &aws_coverage);
        points_left_to_streams += left_out;
        let Some(to_write) = to_write else {
            continue;
        };
        let own = without_collector_queues(&to_write, &collector.0);
        points_left_to_collectors += own.left_out;
        let Some(to_write) = own.payload else {
            continue;
        };
        importer
            .import_metrics(connection.project_id, &connection_key, &to_write)
            .await
            .map_err(|error| store_failure("The metrics could not be written", error))?;
    }
    // What each resource's newest metrics say of it - its readings and the severity of what its
    // rules find - merging the read's payloads with any settled AWS streamed readings. Never
    // fails the read.
    readings::write_from_payloads_with_streamed(
        pool,
        connection.project_id,
        connection.connection_id,
        &read.payloads,
        aws_streamed
            .map(|loaded| loaded.readings)
            .unwrap_or_default(),
        now,
    )
    .await;
    read.points_written = read
        .points_written
        .saturating_sub(points_left_to_streams + points_left_to_collectors);
    Ok(AwsRead { read, synced })
}

/// Reads one AWS, Azure or Google Cloud connection (Node's `CloudConnectionPullRunner.run`): an
/// AWS account's resources and key metrics from CloudWatch, an Azure connection's from
/// Resource Manager and Azure Monitor, or a Google Cloud connection's from Cloud Monitoring,
/// kept and handed to the metrics ingest; then its costs; and records the outcome - when it
/// read, what it found, the error, where it got to and when it reads next.
async fn read_resources_connection(
    pool: &PgPool,
    reading: &CloudReading,
    clouds: &Clouds,
    importer: &dyn ou_workers::TelemetryImporter,
    audit: Option<&dyn CloudAuditSink>,
    connection: CloudReadConnection<'_>,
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
    let settings = ConnectionSettings::from_row(
        connection.project_id,
        connection.connection_id,
        connection.provider,
        connection.config,
        secrets_text.as_deref().unwrap_or(""),
        connection.encryption_secret,
        previous_secret.as_deref(),
    );
    let outcome = match &settings {
        Ok(settings) => {
            run_aws_read(
                pool,
                clouds,
                reading.deps.clickhouse.as_ref(),
                reading.deps.valkey.as_deref(),
                importer,
                connection,
                settings,
                now,
            )
            .await
        }
        Err(error) => Err(error.clone()),
    };
    let (AwsRead { read, synced }, settings) = match (outcome, settings) {
        (Ok(read), Ok(settings)) => (read, settings),
        (Err(error), _) | (Ok(_), Err(error)) => {
            let kind = failure_kind_word(error.kind);
            record_failed_read(pool, connection, &error.message, kind, started, now).await?;
            return Ok(());
        }
    };

    let mut warnings = read.warnings.clone();
    if synced.has_more {
        warnings.push(MORE_RESOURCES_WARNING.to_string());
    }

    // The inventory, on its own beat: every resource of the accounts, with its tags,
    // properties, relationships and endpoints. A refused credential fails the read.
    let mut state = read.next_state.clone();
    let lane = LaneAsk {
        pool,
        clouds,
        settings: &settings,
        provider: normalize_cloud_provider(connection.provider).unwrap_or_default(),
        project_id: connection.project_id,
        connection_id: connection.connection_id,
        now,
        deadline: started + CLOUD_READ_DEADLINE,
    };
    let inventory = match run_inventory(&lane, &mut state).await {
        Ok(inventory) => inventory,
        Err(error) => {
            let kind = failure_kind_word(error.kind);
            record_failed_read(pool, connection, &error.message, kind, started, now).await?;
            return Ok(());
        }
    };
    warnings.extend(inventory.warnings.iter().cloned());
    // The project's budget refused new resources: said once, and not a reason to read again
    // within a minute.
    if synced.budget_reached
        || inventory
            .synced
            .as_ref()
            .is_some_and(|listed| listed.budget_reached)
    {
        warnings.push(resource_budget_warning());
    }

    // What changed, after the inventory: a just-listed resource is matched.
    let sink = ChangeSink {
        pool,
        claims: reading.deps.claims.as_deref(),
        cache: Some(reading.deps.cache.as_ref()),
        clickhouse: reading.deps.clickhouse.as_ref(),
    };
    let changes = match run_changes_with_audit(&lane, &sink, audit, &mut state).await {
        Ok(changes) => changes,
        Err(error) => {
            let kind = failure_kind_word(error.kind);
            record_failed_read(pool, connection, &error.message, kind, started, now).await?;
            return Ok(());
        }
    };
    warnings.extend(changes.warnings.iter().cloned());

    keep_read_accounts(pool, reading, connection, &read, &synced, &inventory, now).await;

    // What the accounts cost, on its own slower beat, once the accounts are known.
    let costs = read_costs(
        reading,
        connection.row,
        state,
        connection.connection_id,
        connection.project_id,
        connection.provider,
        connection.config,
        connection.encryption_secret,
        &read.accounts,
        connection.interval_min,
        now,
        Some(started + CLOUD_READ_DEADLINE),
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

    // The project's apps tied to the cloud resources they run as again (#10407): an App Service
    // site or slot or a Container App an Azure read listed, an App Runner or ECS service an AWS
    // one did, is matched, and one it archived - gone from its account, or moved - lets its app
    // go. Never fails the read: the hourly sweep links again.
    link_platform_resources_safely(pool, connection.project_id, None).await;

    // What the connection holds after the last sync of this read; one with resources left to
    // add carries on within a minute.
    let listed = inventory.synced.as_ref();
    let held = listed.unwrap_or(&synced);
    let status =
        if read.complete && !synced.has_more && !listed.is_some_and(|listed| listed.has_more) {
            "success"
        } else {
            "partial"
        };
    warnings.truncate(SUMMARY_WARNINGS);
    let summary = json!({
        "status": status,
        "accounts": read.accounts,
        "resourceCount": held.resource_count,
        "resourceTypes": held.resource_types_json(),
        "regions": held.regions_json(),
        "newResources": synced.new_resources + listed.map_or(0, |listed| listed.new_resources),
        "archivedResources": synced.archived_resources
            + listed.map_or(0, |listed| listed.archived_resources),
        "pointsWritten": read.points_written,
        "changesRecorded": changes.recorded,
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
/// for each account the read or the inventory reached, named after what its cloud calls it when
/// the inventory said, marked listed in full when the inventory listed it to its last page, and
/// each one's resources counted again when the inventory ran or the read added or archived any.
/// Never fails the read: what cannot be kept is logged.
async fn keep_read_accounts(
    pool: &PgPool,
    reading: &CloudReading,
    connection: CloudReadConnection<'_>,
    read: &CloudReadResult,
    synced: &SyncResult,
    inventory: &InventoryLaneOutcome,
    now: DateTime<Utc>,
) {
    let name: String = connection
        .row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let provider = normalize_cloud_provider(connection.provider).unwrap_or("aws");
    let finder = Finder {
        project_id: connection.project_id,
        connection_id: connection.connection_id,
        connection_name: &name,
        provider,
        base_url: &reading.base_url,
    };
    let names: BTreeMap<String, String> = inventory
        .accounts
        .iter()
        .filter_map(|account| {
            let name = account.name.as_deref()?;
            Some((account.account_id.to_lowercase(), name.to_string()))
        })
        .collect();
    let account_ids: Vec<String> = read
        .accounts
        .iter()
        .cloned()
        .chain(
            inventory
                .accounts
                .iter()
                .map(|account| account.account_id.clone()),
        )
        .collect();
    let listed_in_full: Vec<String> = inventory
        .listed_in_full
        .iter()
        .map(|account_id| account_id.trim().to_lowercase())
        .collect();
    let kept =
        keep_accounts_listed(pool, &finder, &account_ids, &names, &listed_in_full, now).await;
    if !inventory.ran && synced.new_resources == 0 && synced.archived_resources == 0 {
        return;
    }
    let rows = match load_account_rows(pool, connection.project_id, provider).await {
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
        if let Err(error) = refresh_account_summary(
            pool,
            connection.project_id,
            provider,
            row.id,
            &row.account_id,
        )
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
    connection: CloudReadConnection<'_>,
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

/// Claims the device management connections whose read is due and queues their jobs, and
/// records for each how long since it was last read (`DeviceManagementScheduler`'s
/// `enqueueDueConnections`): so the alert of a connection nothing can read any more still
/// rises. One that was never scheduled has nothing due of it yet.
pub async fn enqueue_due_fleet_reads(
    pool: &PgPool,
    queue: &dyn WorkerQueueBackend,
    clickhouse: Option<&ClickHouseClient>,
    env: &EnvSource,
    deadline: &JobDeadline,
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
    let queued = enqueue_due_connection_reads(pool, queue, &FLEET_DUE_READS, deadline, now)
        .await?
        .queued;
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

/// What a read of an Azure connection's event hubs holds a project to (`isAdmitted`): a plan
/// with telemetry, then the ingest's own admission - not blocked, and taken by pay-as-you-go
/// billing.
struct EventHubsAdmission<'a> {
    pool: &'a PgPool,
    deps: &'a ExecutorDeps,
    importer: &'a dyn ou_workers::TelemetryImporter,
}

#[async_trait]
impl StreamAdmission for EventHubsAdmission<'_> {
    async fn is_admitted(&self, project_id: Uuid) -> Result<bool, String> {
        if !telemetry_allowed(self.pool, self.deps, project_id).await {
            return Ok(false);
        }
        self.importer.admit(project_id).await
    }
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
    /// Optional Cloud Audit Logs sink (`CloudAuditSecurityEvents`, wired by `ou-domain-platform`).
    audit: Option<Arc<dyn CloudAuditSink>>,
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
                let tick = enqueue_due_connection_reads(
                    &self.deps.pool,
                    &PgQueueBackend::new(self.deps.pool.clone()),
                    &CLOUD_DUE_READS,
                    &ctx.deadline,
                    now,
                )
                .await
                .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: tick.queued,
                    summary: format!("Queued {} due cloud connection read(s).", tick.queued),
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
                let ran = read_single_cloud_connection_with_audit(
                    &self.deps.pool,
                    cid,
                    enc_secret,
                    None,
                    Some(&self.costs),
                    self.audit.as_deref(),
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
                let tick = enqueue_due_connection_reads(
                    &self.deps.pool,
                    &PgQueueBackend::new(self.deps.pool.clone()),
                    &CONTROLLER_DUE_READS,
                    &ctx.deadline,
                    now,
                )
                .await
                .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: tick.queued,
                    summary: format!(
                        "Queued {} due network controller connection read(s).",
                        tick.queued
                    ),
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
                    &PgQueueBackend::new(self.deps.pool.clone()),
                    self.deps.clickhouse.as_ref(),
                    &self.deps.env,
                    &ctx.deadline,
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
                let Some(importer) = self.deps.telemetry_importer.as_deref() else {
                    return Err(HandlerError::Failed(format!(
                        "{EVENT_HUBS_READ_ONE_JOB} hands what it reads to the telemetry ingest, which this process did not give the workers."
                    )));
                };
                let clouds = self
                    .costs
                    .clouds
                    .as_ref()
                    .map_err(|error| HandlerError::Failed(error.clone()))?;
                // `shouldBlockPrivateAddresses`: always on OneUptime Cloud.
                let connector = TlsKafkaConnector {
                    block_private: self.deps.billing_enabled
                        || self.deps.env.parse_switch(
                            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
                            false,
                            false,
                            &mut Vec::new(),
                        ),
                };
                let admission = EventHubsAdmission {
                    pool: &self.deps.pool,
                    deps: &self.deps,
                    importer,
                };
                let previous_secret = self.deps.env.previous_encryption_secret();
                let reading = StreamReadDeps {
                    pool: &self.deps.pool,
                    clouds,
                    connector: &connector,
                    importer,
                    admission: &admission,
                    cache: self
                        .deps
                        .valkey
                        .as_deref()
                        .map(|valkey| valkey as &dyn ou_cache::CacheBackend),
                    encryption_secret: enc_secret,
                    previous_encryption_secret: previous_secret.as_deref(),
                };
                let outcome = read_azure(&reading, cid, now).await;
                // What it read is on the connection; the summary names no cloud data.
                Ok(JobExecutionResult {
                    records_processed: u64::try_from(outcome.events).unwrap_or(u64::MAX),
                    summary: format!(
                        "{EVENT_HUBS_READ_ONE_JOB} {cid}: {}, {} events",
                        outcome.status.as_str(),
                        outcome.events
                    ),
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
        audit: None,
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

/// Overrides [`CLOUD_READ_ONE_JOB`] on `registry` so every `CloudConnection:Read` hands its
/// accounts' audit records to `audit` while the project's Cloud audit logs are on.
pub fn register_cloud_read_executor_with_audit(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    audit: Arc<dyn CloudAuditSink>,
) {
    let exec: Arc<dyn DomainJobExecutor> = Arc::new(ConnectionReadsExecutor {
        deps: deps.clone(),
        costs: CloudReading::of(deps),
        audit: Some(audit),
    });
    registry.register_job(CLOUD_READ_ONE_JOB, exec);
}
