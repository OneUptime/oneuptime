//! Live scheduler and single-connection reader executors for Cloud, Meraki (Network
//! Controller), Device Management (MDM), and Azure Event Hubs connections (`#14467` Finding 1).
//!
//! Overrides the placeholder sweeps in `ou-workers/src/executors/domain_sweeps.rs` and
//! `domain_jobs.rs` via `infra_jobs::register_executors` (which runs after `ou-workers`).
//! Every due read queues a named job onto `"Worker"` at the connection's own interval and
//! writes truthful `lastPulledAt` / `lastSuccessfulPullAt` / `lastError` / `lastPullResult`
//! outcomes — never falsely showing a connection as "Working".

pub(super) use crate::cloud_costs::accounts::{
    keep_accounts_listed, load_account_rows, refresh_account_summary, Finder,
};
pub(super) use crate::cloud_costs::lane::{run_costs, CostLane};
pub(super) use crate::cloud_costs::records::{
    ReadBudget, CLOUD_COSTS_MAX_DURATION, CLOUD_COSTS_MAX_REQUESTS,
};
pub(super) use crate::cloud_costs::savings::{
    run_savings, CLOUD_SAVINGS_MAX_DURATION, CLOUD_SAVINGS_MAX_REQUESTS,
};
pub(super) use crate::cloud_parity::{
    normalize_cloud_provider, read_cloud_added_metrics, CloudAddedMetric,
};
pub(super) use crate::cloud_reads::account_reads;
pub(super) use crate::cloud_reads::aws_read::{
    held_regions, read_aws, AwsReadAsk, CloudReadResult, CLOUD_READ_MAX_DURATION,
    CLOUD_READ_MAX_REQUESTS,
};
pub(super) use crate::cloud_reads::azure_read::{
    is_read_type, load_known, read_subscriptions, AzureReadAsk,
};
pub(super) use crate::cloud_reads::changes::ChangeSink;
pub(super) use crate::cloud_reads::collector_queues::{
    find_collector_queues, split_messaging_metric_names, without_collector_queues, CollectorQueues,
    COLLECTOR_QUEUES_UNKNOWN_WARNING, COLLECTOR_QUEUE_LOOKBACK_MS,
};
pub(super) use crate::cloud_reads::gcp_read::{read_projects, GcpReadAsk};
pub(super) use crate::cloud_reads::holders;
pub(super) use crate::cloud_reads::lanes::{
    is_inventory_due, run_changes_with_audit, run_inventory, CloudAuditSink, InventoryLaneOutcome,
    LaneAsk, ReadEnd,
};
pub(super) use crate::cloud_reads::readings;
pub(super) use crate::cloud_reads::resource_sync::{
    self, load_held, resource_budget_warning, SyncResult,
};
pub(super) use crate::cloud_reads::streamed::{without_streamed_metrics, StreamedMetrics};
pub(super) use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
pub(super) use crate::cloud_savings::clouds::Clouds;
pub(super) use crate::cloud_streams::event_hubs::TlsKafkaConnector;
pub(super) use crate::cloud_streams::reader::{
    read_azure, CloudStreamReadOutcome, StreamAdmission, StreamReadDeps,
};
pub(super) use crate::device_management::check_ins::{
    record_connection_reads, ReadConnection, ReadWent,
};
pub(super) use crate::device_management::device::Provider;
pub(super) use crate::device_management::runner::{FleetOutcome, FleetReader};
pub(super) use crate::device_management::settings;
pub(super) use crate::device_management::sync::Owner;
pub(super) use crate::device_management::transport::Guarded;
pub(super) use crate::live_clients::{
    connection_read_job, LiveCloudConnectionClient, CLOUD_CONNECTION_READ_QUEUE,
    DEVICE_MANAGEMENT_READ_QUEUE, NETWORK_CONTROLLER_READ_QUEUE, WORKER_QUEUE_NAME,
};
pub(super) use crate::network_controller::runner::{
    is_telemetry_allowed, ControllerReader, ReadOutcome, DEFAULT_READ_INTERVAL,
};
pub(super) use crate::state::CloudConnectionClient;
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, SubsecRound, Utc};
pub(super) use ou_cache::CacheBackend;
pub(super) use ou_config::EnvSource;
pub(super) use ou_db_ch::ClickHouseClient;
pub(super) use ou_jobs::{EnqueueJob, PgJobQueue};
pub(super) use ou_model_hooks::js;
pub(super) use ou_runtime::app_metrics::access::CONNECTION_READ_DUE_UNCLAIMED;
pub(super) use ou_telemetry::aws_stream_stack::{aws_stream_coverage, AwsStreamCoverage};
pub(super) use ou_telemetry::cloud_connection_service::ensure_cloud_connection_service;
pub(super) use ou_telemetry::cloud_stream_readings::{
    load as load_streamed_readings, LoadedStreamedReadings,
};
pub(super) use ou_telemetry::discovery::cloud_app_resource::link_platform_resources_safely;
pub(super) use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec,
};
pub(super) use ou_workers::cron::{HandlerError, WorkerJobContext};
pub(super) use ou_workers::execution::JobDeadline;
pub(super) use ou_workers::executors::finding_alerts::server_url;
pub(super) use ou_workers::executors::support::failed;
pub(super) use ou_workers::queues::QueueName;
pub(super) use ou_workers::{ExecutorDeps, PgQueueBackend, WorkerQueueBackend};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{BTreeMap, HashMap};
pub(super) use std::sync::Arc;
pub(super) use std::time::Instant;
pub(super) use uuid::Uuid;

mod runners;

pub use runners::*;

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

/// How many minutes lie between two reads of a connection: what it says, which the Dashboard
/// saves as text for a cloud (`getCloudConnectionReadIntervalInMinutes`), or else its provider's
/// default.
pub fn configured_read_interval_minutes(
    provider: &str,
    config: Option<&Value>,
    default_min: i64,
) -> i64 {
    let said = config
        .and_then(|config| config.get("readIntervalInMinutes"))
        .map(js::to_number);
    let mut offered = VALID_INTERVALS_MINUTES.iter().copied();
    if let Some(minutes) = offered.find(|minutes| said == Some(*minutes as f64)) {
        return minutes;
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
            clouds: Clouds::new(Arc::clone(&deps.env), Some(Arc::clone(&deps.cache))),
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
/// before the read's `end`. What the server's stop cut short is read again from where it began.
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
    end: &ReadEnd,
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
    let before = state.clone();
    let budget = end.budget(CLOUD_COSTS_MAX_REQUESTS, CLOUD_COSTS_MAX_DURATION);
    let read = run_costs(&lane, &mut state, now, budget).await;
    if end.has_stopped() {
        return CostsOutcome::Read {
            warnings: Vec::new(),
            state: before,
        };
    }
    let mut warnings = match read {
        Ok(outcome) => outcome.warnings,
        Err(error) => return CostsOutcome::Refused(error),
    };
    // The ways to spend less, once a day, once the accounts have their rows.
    let before = state.clone();
    let budget = end.budget(CLOUD_SAVINGS_MAX_REQUESTS, CLOUD_SAVINGS_MAX_DURATION);
    let read = run_savings(&lane, &mut state, now, budget).await;
    if end.has_stopped() {
        return CostsOutcome::Read {
            warnings,
            state: before,
        };
    }
    match read {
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
    costs: Option<&CloudReading>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    read_single_cloud_connection_with_audit(
        pool,
        connection_id,
        encryption_secret,
        costs,
        None,
        now,
        &JobDeadline::none(),
    )
    .await
}

/// Reads a single `CloudConnection`, handing its accounts' audit records to `audit` while the
/// project's Cloud audit logs are on (`CloudAuditSecurityEvents`). Once `job` ends it asks the
/// cloud nothing more, keeps what it has read, and the next read goes on a minute later.
pub async fn read_single_cloud_connection_with_audit(
    pool: &PgPool,
    connection_id: Uuid,
    encryption_secret: &str,
    costs: Option<&CloudReading>,
    audit: Option<&dyn CloudAuditSink>,
    now: DateTime<Utc>,
    job: &JobDeadline,
) -> Result<bool, sqlx::Error> {
    let end = ReadEnd::of_read(Instant::now(), job);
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
                job,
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
    if let Some(Ok(clouds)) = costs.map(|reading| &reading.clouds) {
        client = client.with_clouds(clouds.clone());
    }

    let ctx = crate::state::ConnectionTestContext {
        project_id: Some(project_id.to_string()),
        encryption_secret: Some(encryption_secret.to_string()),
        previous_encryption_secret: None,
    };
    let payload = json!({
        "connectionId": connection_id.to_string(),
    });

    let outcome = match client.test_connection(&ctx, &payload).await {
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
            &end,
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
