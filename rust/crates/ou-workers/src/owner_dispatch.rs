//! Single-SQL `OwnerNotifications:Dispatch` engine (`#12153`).
//!
//! Replaces 65 individual 1-minute owner-notification crons (38 explicit `RunCron` +
//! 27 `ResourceOwnersAdded` jobs) with a single Postgres `UNION ALL` statement combining:
//! - One `SELECT <source> WHERE EXISTS (...)` per owner/event table (always excluding
//!   soft-deleted rows with `"pending"."deletedAt" IS NULL`), and
//! - One `OwnerNotificationDelivery` incomplete-kind check (`status = 'Pending'` or
//!   `feedStatus = 'Pending'` with `attemptedAt <= $1::timestamptz`).
//!
//! Only jobs with pending work are bulk-enqueued (chunked at [`MAX_JOBS_PER_BULK_ADD`])
//! using `idempotency_key = "owner-notification-run-<jobName>"` and high priority
//! (LIFO priority semantics).

use crate::queues::{QueueName, MAX_JOBS_PER_BULK_ADD};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_jobs::EnqueueJob;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Row};
use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use thiserror::Error;

/// Canonical name of the single-SQL owner notification dispatcher cron job.
pub const OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME: &str = "OwnerNotifications:Dispatch";

/// High scheduling priority mirroring BullMQ `lifo: true` so dispatched owner jobs
/// run ahead of ordinary queued batch work (having already waited once as the dispatcher).
pub const OWNER_NOTIFICATION_LIFO_PRIORITY: i32 = 100;

/// Minutes a pending owner notification row must sit untouched before being resumed (`RESUME_AFTER_MINUTES`).
pub const OWNER_NOTIFICATION_RESUME_AFTER_MINUTES: i64 = 2;

/// Hold grace window after resource creation before sending "Created" owner emails (`SENT_AFTER_CREATED_IN_MINUTES`).
pub const CREATED_NOTIFICATION_SENT_AFTER_MINUTES: i64 = 1;

/// Maximum hold duration for "Created" owner emails (`HELD_FOR_AT_MOST_MINUTES`).
pub const CREATED_NOTIFICATION_HELD_MAX_MINUTES: i64 = 5;

/// Number of explicit `RunCron` owner notification jobs dispatched by `OwnerNotifications:Dispatch`.
pub const EXPLICIT_RUN_CRON_OWNER_JOB_COUNT: usize = 38;

/// Number of `ResourceOwnersAdded` wrapper jobs dispatched by `OwnerNotifications:Dispatch`.
pub const RESOURCE_OWNERS_ADDED_JOB_COUNT: usize = 27;

/// Total number of owner notification jobs dispatched by `OwnerNotifications:Dispatch` (38 + 27 = 65).
pub const DISPATCHED_OWNER_NOTIFICATION_JOB_COUNT: usize =
    EXPLICIT_RUN_CRON_OWNER_JOB_COUNT + RESOURCE_OWNERS_ADDED_JOB_COUNT;

/// Builds the idempotency / deduplication key for a dispatched owner notification run.
///
/// Exact parity with `OwnerNotificationDispatch.getRunKey`:
/// `"owner-notification-run-<jobName>"`.
pub fn owner_notification_run_key(job_name: &str) -> String {
    format!("owner-notification-run-{job_name}")
}

/// Computes `now - 2 minutes` (`OwnerNotificationDeliveries.getLeftAloneSince`).
pub fn owner_delivery_left_alone_since(now: DateTime<Utc>) -> DateTime<Utc> {
    now - ChronoDuration::minutes(OWNER_NOTIFICATION_RESUME_AFTER_MINUTES)
}

/// All persisted `OwnerNotificationKind` variants from `OwnerNotificationDelivery.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum OwnerNotificationKind {
    /// Incident created.
    IncidentCreated,
    /// Incident state changed.
    IncidentStateChanged,
    /// Incident public note posted.
    IncidentPublicNotePosted,
    /// Incident internal note posted.
    IncidentInternalNotePosted,
    /// Incident owner added.
    IncidentOwnerAdded,
    /// Incident unresolved reminder.
    IncidentReminder,
    /// Alert created.
    AlertCreated,
    /// Alert state changed.
    AlertStateChanged,
    /// Alert internal note posted.
    AlertInternalNotePosted,
    /// Alert owner added.
    AlertOwnerAdded,
    /// Alert unresolved reminder.
    AlertReminder,
    /// Incident episode created.
    IncidentEpisodeCreated,
    /// Incident episode state changed.
    IncidentEpisodeStateChanged,
    /// Incident episode public note posted.
    IncidentEpisodePublicNotePosted,
    /// Incident episode internal note posted.
    IncidentEpisodeInternalNotePosted,
    /// Incident added to episode.
    IncidentEpisodeIncidentAdded,
    /// Incident episode owner added.
    IncidentEpisodeOwnerAdded,
    /// Alert episode created.
    AlertEpisodeCreated,
    /// Alert episode state changed.
    AlertEpisodeStateChanged,
    /// Alert episode internal note posted.
    AlertEpisodeInternalNotePosted,
    /// Alert added to episode.
    AlertEpisodeAlertAdded,
    /// Alert episode owner added.
    AlertEpisodeOwnerAdded,
    /// Monitor created.
    MonitorCreated,
    /// Monitor status changed.
    MonitorStatusChanged,
    /// Monitor owner added.
    MonitorOwnerAdded,
    /// Scheduled maintenance created.
    ScheduledMaintenanceCreated,
    /// Scheduled maintenance state changed.
    ScheduledMaintenanceStateChanged,
    /// Scheduled maintenance public note posted.
    ScheduledMaintenancePublicNotePosted,
    /// Scheduled maintenance internal note posted.
    ScheduledMaintenanceInternalNotePosted,
    /// Scheduled maintenance owner added.
    ScheduledMaintenanceOwnerAdded,
    /// Scheduled maintenance reminder.
    ScheduledMaintenanceReminder,
    /// Status page created.
    StatusPageCreated,
    /// Status page announcement created.
    StatusPageAnnouncementCreated,
    /// Status page owner added.
    StatusPageOwnerAdded,
    /// SLO owner added.
    ServiceLevelObjectiveOwnerAdded,
    /// Network device owner added.
    NetworkDeviceOwnerAdded,
    /// Probe owner added.
    ProbeOwnerAdded,
    /// AI agent owner added.
    AIAgentOwnerAdded,
    /// Data asset (table) owner added.
    DataAssetOwnerAdded,
    /// Data store owner added.
    DataStoreOwnerAdded,
    /// Data pipeline owner added.
    DataPipelineOwnerAdded,
    /// Service owner added.
    ServiceOwnerAdded,
    /// RUM application owner added.
    RumApplicationOwnerAdded,
    /// Database server owner added.
    DatabaseServerOwnerAdded,
    /// Message queue owner added.
    MessageQueueOwnerAdded,
    /// Host owner added.
    HostOwnerAdded,
    /// Kubernetes cluster owner added.
    KubernetesClusterOwnerAdded,
    /// Docker host owner added.
    DockerHostOwnerAdded,
    /// Docker Swarm cluster owner added.
    DockerSwarmClusterOwnerAdded,
    /// Podman host owner added.
    PodmanHostOwnerAdded,
    /// Proxmox cluster owner added.
    ProxmoxClusterOwnerAdded,
    /// OpenStack cloud owner added.
    OpenStackCloudOwnerAdded,
    /// VMware vCenter owner added.
    VMwareVCenterOwnerAdded,
    /// XCP-ng pool owner added.
    XcpNgPoolOwnerAdded,
    /// Ceph cluster owner added.
    CephClusterOwnerAdded,
    /// Storage array owner added.
    StorageArrayOwnerAdded,
    /// IoT fleet owner added.
    IoTFleetOwnerAdded,
    /// Cloud resource owner added.
    CloudResourceOwnerAdded,
    /// Serverless function owner added.
    ServerlessFunctionOwnerAdded,
    /// Dashboard owner added.
    DashboardOwnerAdded,
    /// Workflow owner added.
    WorkflowOwnerAdded,
    /// Runbook owner added.
    RunbookOwnerAdded,
    /// On-call duty policy owner added.
    OnCallDutyPolicyOwnerAdded,
    /// On-call duty policy schedule owner added.
    OnCallDutyPolicyScheduleOwnerAdded,
    /// Incoming call policy owner added.
    IncomingCallPolicyOwnerAdded,
    /// Monitor group owner added.
    MonitorGroupOwnerAdded,
    /// Runner owner added.
    RunnerOwnerAdded,
    /// Incident member added.
    IncidentMemberAdded,
}

impl OwnerNotificationKind {
    /// Exact persisted string value stored in `"OwnerNotificationDelivery"."kind"`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IncidentCreated => "IncidentCreated",
            Self::IncidentStateChanged => "IncidentStateChanged",
            Self::IncidentPublicNotePosted => "IncidentPublicNotePosted",
            Self::IncidentInternalNotePosted => "IncidentInternalNotePosted",
            Self::IncidentOwnerAdded => "IncidentOwnerAdded",
            Self::IncidentReminder => "IncidentReminder",
            Self::AlertCreated => "AlertCreated",
            Self::AlertStateChanged => "AlertStateChanged",
            Self::AlertInternalNotePosted => "AlertInternalNotePosted",
            Self::AlertOwnerAdded => "AlertOwnerAdded",
            Self::AlertReminder => "AlertReminder",
            Self::IncidentEpisodeCreated => "IncidentEpisodeCreated",
            Self::IncidentEpisodeStateChanged => "IncidentEpisodeStateChanged",
            Self::IncidentEpisodePublicNotePosted => "IncidentEpisodePublicNotePosted",
            Self::IncidentEpisodeInternalNotePosted => "IncidentEpisodeInternalNotePosted",
            Self::IncidentEpisodeIncidentAdded => "IncidentEpisodeIncidentAdded",
            Self::IncidentEpisodeOwnerAdded => "IncidentEpisodeOwnerAdded",
            Self::AlertEpisodeCreated => "AlertEpisodeCreated",
            Self::AlertEpisodeStateChanged => "AlertEpisodeStateChanged",
            Self::AlertEpisodeInternalNotePosted => "AlertEpisodeInternalNotePosted",
            Self::AlertEpisodeAlertAdded => "AlertEpisodeAlertAdded",
            Self::AlertEpisodeOwnerAdded => "AlertEpisodeOwnerAdded",
            Self::MonitorCreated => "MonitorCreated",
            Self::MonitorStatusChanged => "MonitorStatusChanged",
            Self::MonitorOwnerAdded => "MonitorOwnerAdded",
            Self::ScheduledMaintenanceCreated => "ScheduledMaintenanceCreated",
            Self::ScheduledMaintenanceStateChanged => "ScheduledMaintenanceStateChanged",
            Self::ScheduledMaintenancePublicNotePosted => "ScheduledMaintenancePublicNotePosted",
            Self::ScheduledMaintenanceInternalNotePosted => {
                "ScheduledMaintenanceInternalNotePosted"
            }
            Self::ScheduledMaintenanceOwnerAdded => "ScheduledMaintenanceOwnerAdded",
            Self::ScheduledMaintenanceReminder => "ScheduledMaintenanceReminder",
            Self::StatusPageCreated => "StatusPageCreated",
            Self::StatusPageAnnouncementCreated => "StatusPageAnnouncementCreated",
            Self::StatusPageOwnerAdded => "StatusPageOwnerAdded",
            Self::ServiceLevelObjectiveOwnerAdded => "ServiceLevelObjectiveOwnerAdded",
            Self::NetworkDeviceOwnerAdded => "NetworkDeviceOwnerAdded",
            Self::ProbeOwnerAdded => "ProbeOwnerAdded",
            Self::AIAgentOwnerAdded => "AIAgentOwnerAdded",
            Self::DataAssetOwnerAdded => "DataAssetOwnerAdded",
            Self::DataStoreOwnerAdded => "DataStoreOwnerAdded",
            Self::DataPipelineOwnerAdded => "DataPipelineOwnerAdded",
            Self::ServiceOwnerAdded => "ServiceOwnerAdded",
            Self::RumApplicationOwnerAdded => "RumApplicationOwnerAdded",
            Self::DatabaseServerOwnerAdded => "DatabaseServerOwnerAdded",
            Self::MessageQueueOwnerAdded => "MessageQueueOwnerAdded",
            Self::HostOwnerAdded => "HostOwnerAdded",
            Self::KubernetesClusterOwnerAdded => "KubernetesClusterOwnerAdded",
            Self::DockerHostOwnerAdded => "DockerHostOwnerAdded",
            Self::DockerSwarmClusterOwnerAdded => "DockerSwarmClusterOwnerAdded",
            Self::PodmanHostOwnerAdded => "PodmanHostOwnerAdded",
            Self::ProxmoxClusterOwnerAdded => "ProxmoxClusterOwnerAdded",
            Self::OpenStackCloudOwnerAdded => "OpenStackCloudOwnerAdded",
            Self::VMwareVCenterOwnerAdded => "VMwareVCenterOwnerAdded",
            Self::XcpNgPoolOwnerAdded => "XcpNgPoolOwnerAdded",
            Self::CephClusterOwnerAdded => "CephClusterOwnerAdded",
            Self::StorageArrayOwnerAdded => "StorageArrayOwnerAdded",
            Self::IoTFleetOwnerAdded => "IoTFleetOwnerAdded",
            Self::CloudResourceOwnerAdded => "CloudResourceOwnerAdded",
            Self::ServerlessFunctionOwnerAdded => "ServerlessFunctionOwnerAdded",
            Self::DashboardOwnerAdded => "DashboardOwnerAdded",
            Self::WorkflowOwnerAdded => "WorkflowOwnerAdded",
            Self::RunbookOwnerAdded => "RunbookOwnerAdded",
            Self::OnCallDutyPolicyOwnerAdded => "OnCallDutyPolicyOwnerAdded",
            Self::OnCallDutyPolicyScheduleOwnerAdded => "OnCallDutyPolicyScheduleOwnerAdded",
            Self::IncomingCallPolicyOwnerAdded => "IncomingCallPolicyOwnerAdded",
            Self::MonitorGroupOwnerAdded => "MonitorGroupOwnerAdded",
            Self::RunnerOwnerAdded => "RunnerOwnerAdded",
            Self::IncidentMemberAdded => "IncidentMemberAdded",
        }
    }
}

/// Predicate shape used in each `EXISTS (...)` branch of the owner-dispatch probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum OwnerTablePredicate {
    /// `"pending"."<column>" = FALSE`
    BoolColumnFalse {
        /// Boolean column name.
        column: &'static str,
    },
    /// `"pending"."<column>" = FALSE AND "pending"."isPublished" = TRUE`
    PublishedBoolColumnFalse {
        /// Boolean column name.
        column: &'static str,
    },
    /// `"pending"."<column>" = FALSE AND "pending"."createdAt" <= $p::timestamptz`: the
    /// records let go long enough ago (`getCreatedNotificationsDueQueries`).
    CreatedBeforeHold {
        /// The table's own "owners told it was created" column:
        /// `isOwnerNotifiedOfResourceCreation` on Incident, `isOwnerNotifiedOfAlertCreation` on Alert.
        column: &'static str,
    },
    /// `"pending"."createdNotificationHeldAt" <= $p::timestamptz`
    HeldBeforeMax,
    /// `"pending"."nextReminderNotificationAt" < $p::timestamptz`
    ReminderDue,
}

/// One Postgres table probe contributing a `UNION ALL SELECT <source> WHERE EXISTS (...)` branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct OwnerTableProbe {
    /// Quoted Postgres table name (e.g. `"IncidentOwnerUser"`).
    pub table_name: &'static str,
    /// Predicate checked on `"pending"`.
    pub predicate: OwnerTablePredicate,
}

/// Origin classification of a dispatched owner notification job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwnerJobRegistrationKind {
    /// Explicit `RunCron(..., { dispatchedBy: OwnerNotificationJobs.whenThereIsWork(...) })` (38 jobs).
    ExplicitRunCron,
    /// Generated via `runResourceOwnerAddedJob<T>(...)` wrapper (27 jobs).
    ResourceOwnersAdded,
}

/// Registration metadata for one owner notification job managed by `OwnerNotifications:Dispatch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DispatchedOwnerNotificationJob {
    /// Canonical job name (e.g. `"IncidentOwner:SendCreatedResourceEmail"`).
    pub job_name: String,
    /// Queue this job runs on (always `QueueName::Worker`).
    pub queue_name: QueueName,
    /// Whether this job came from explicit `RunCron` (38) or `ResourceOwnersAdded` (27).
    pub registration_kind: OwnerJobRegistrationKind,
    /// `OwnerNotificationDelivery.kind` values resumed by this job.
    pub kinds: Vec<OwnerNotificationKind>,
    /// Postgres table probes checked in the single `UNION ALL` statement.
    pub probes: Vec<OwnerTableProbe>,
    /// Optional owner table name used to check whether the owning product is turned off.
    pub product_gate_table: Option<String>,
}

/// Bound parameter in the generated `OwnerNotificationProbe` SQL statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwnerProbeParam {
    /// `TIMESTAMPTZ` parameter (`$1`, `$2`, ...).
    Timestamp(DateTime<Utc>),
}

/// Generated single-SQL probe ready for Postgres execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerNotificationProbe {
    /// Complete Postgres `UNION ALL` SQL query.
    pub sql: String,
    /// Ordered positional parameters (`$1` = `parameters[0]`, etc.).
    pub parameters: Vec<OwnerProbeParam>,
    /// Maps each numeric `source` index in SQL back to its owning job name.
    pub source_jobs: Vec<String>,
}

/// One row returned by the single-SQL `UNION ALL` owner notification probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerProbeRow {
    /// Source index matching `OwnerNotificationProbe::source_jobs` (when table has pending rows).
    pub source: Option<i32>,
    /// Incomplete `OwnerNotificationDelivery.kind` left part way (when any pending delivery exists).
    pub kind: Option<String>,
}

/// Builds the `OwnerNotificationDelivery` incomplete-kind subquery matching
/// `OwnerNotificationDeliveryService.getKindsLeftPartWaySql`.
pub fn build_kinds_left_part_way_sql(attempted_before_placeholder: &str) -> String {
    format!(
        "SELECT \"kind\" FROM \"OwnerNotificationDelivery\" WHERE \"status\" = 'Pending' AND \"attemptedAt\" <= {attempted_before_placeholder}\nUNION\nSELECT \"kind\" FROM \"OwnerNotificationDelivery\" WHERE \"feedStatus\" = 'Pending' AND \"attemptedAt\" <= {attempted_before_placeholder}"
    )
}

/// Generates the single Postgres `UNION ALL` probe covering the incomplete-kind check
/// and every `EXISTS (...)` table check across `jobs`.
pub fn build_owner_notification_probe(
    jobs: &[DispatchedOwnerNotificationJob],
    now: DateTime<Utc>,
) -> OwnerNotificationProbe {
    let left_alone_since = owner_delivery_left_alone_since(now);
    let created_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_SENT_AFTER_MINUTES);
    let held_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_HELD_MAX_MINUTES);

    let mut parameters = vec![OwnerProbeParam::Timestamp(left_alone_since)];
    let mut parts = vec![format!(
        "SELECT NULL::integer AS \"source\", \"leftPartWay\".\"kind\"::text AS \"kind\" FROM ({}) AS \"leftPartWay\"",
        build_kinds_left_part_way_sql("$1::timestamptz")
    )];
    let mut source_jobs = Vec::new();

    for job in jobs {
        for probe in &job.probes {
            let source_idx = source_jobs.len();
            source_jobs.push(job.job_name.clone());

            let where_clause = match probe.predicate {
                OwnerTablePredicate::BoolColumnFalse { column } => {
                    format!(
                        "\"pending\".\"deletedAt\" IS NULL AND \"pending\".\"{column}\" = FALSE"
                    )
                }
                OwnerTablePredicate::PublishedBoolColumnFalse { column } => {
                    format!(
                        "\"pending\".\"deletedAt\" IS NULL AND \"pending\".\"{column}\" = FALSE AND \"pending\".\"isPublished\" = TRUE"
                    )
                }
                OwnerTablePredicate::CreatedBeforeHold { column } => {
                    parameters.push(OwnerProbeParam::Timestamp(created_before));
                    let p = parameters.len();
                    format!(
                        "\"pending\".\"deletedAt\" IS NULL AND \"pending\".\"{column}\" = FALSE AND \"pending\".\"createdAt\" <= ${p}::timestamptz"
                    )
                }
                OwnerTablePredicate::HeldBeforeMax => {
                    parameters.push(OwnerProbeParam::Timestamp(held_before));
                    let p = parameters.len();
                    format!(
                        "\"pending\".\"deletedAt\" IS NULL AND \"pending\".\"createdNotificationHeldAt\" <= ${p}::timestamptz"
                    )
                }
                OwnerTablePredicate::ReminderDue => {
                    parameters.push(OwnerProbeParam::Timestamp(now));
                    let p = parameters.len();
                    format!(
                        "\"pending\".\"deletedAt\" IS NULL AND \"pending\".\"nextReminderNotificationAt\" < ${p}::timestamptz"
                    )
                }
            };

            let exists_sql = format!(
                "SELECT 1 FROM \"{}\" AS \"pending\" WHERE {where_clause}",
                probe.table_name
            );
            parts.push(format!(
                "SELECT {source_idx}::integer AS \"source\", NULL::text AS \"kind\" WHERE EXISTS ({exists_sql})"
            ));
        }
    }

    OwnerNotificationProbe {
        sql: parts.join("\nUNION ALL\n"),
        parameters,
        source_jobs,
    }
}

/// Errors from owner notification probe execution or dispatch.
#[derive(Debug, Error)]
pub enum OwnerDispatchError {
    /// Database query failed.
    #[error("owner notification probe query failed: {0}")]
    ProbeFailed(String),
    /// Queue bulk enqueue failed.
    #[error("owner notification enqueue failed: {0}")]
    EnqueueFailed(String),
}

/// Executes the generated single-SQL owner notification probe against Postgres or a test double.
#[async_trait]
pub trait OwnerProbeRunner: Send + Sync + fmt::Debug {
    /// Runs `probe` and returns matching `(source, kind)` rows.
    async fn run_probe(
        &self,
        probe: &OwnerNotificationProbe,
    ) -> Result<Vec<OwnerProbeRow>, OwnerDispatchError>;
}

/// PostgreSQL [`OwnerProbeRunner`] executing the generated `UNION ALL` probe directly on `PgPool`.
#[derive(Debug, Clone)]
pub struct PgOwnerProbeRunner {
    pool: PgPool,
}

impl PgOwnerProbeRunner {
    /// Creates a Postgres probe runner backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl OwnerProbeRunner for PgOwnerProbeRunner {
    async fn run_probe(
        &self,
        probe: &OwnerNotificationProbe,
    ) -> Result<Vec<OwnerProbeRow>, OwnerDispatchError> {
        // `build_owner_notification_probe` writes this SQL from the job list's
        // table names and binds every timestamp as a `$n` parameter.
        let mut query = sqlx::query(sqlx::AssertSqlSafe(probe.sql.as_str()));
        for param in &probe.parameters {
            match param {
                OwnerProbeParam::Timestamp(ts) => {
                    query = query.bind(*ts);
                }
            }
        }
        let rows = query
            .fetch_all(&self.pool)
            .await
            .map_err(|e| OwnerDispatchError::ProbeFailed(e.to_string()))?;

        Ok(rows
            .into_iter()
            .map(|r| OwnerProbeRow {
                source: r.try_get("source").ok(),
                kind: r.try_get("kind").ok(),
            })
            .collect())
    }
}

/// In-memory [`OwnerProbeRunner`] for deterministic testing of all 65 owner jobs.
#[derive(Debug, Default)]
pub struct InMemoryOwnerProbeRunner {
    pending_tables: Mutex<BTreeSet<String>>,
    pending_kinds: Mutex<BTreeSet<String>>,
    fail_probe: AtomicBool,
    last_sql: Mutex<Option<String>>,
}

impl InMemoryOwnerProbeRunner {
    /// Creates an empty in-memory probe runner (all tables clean, no pending deliveries).
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `table_name` as having pending un-notified rows.
    pub fn mark_table_pending(&self, table_name: impl Into<String>) {
        self.pending_tables.lock().insert(table_name.into());
    }

    /// Clears a previously marked pending table.
    pub fn clear_table_pending(&self, table_name: &str) {
        self.pending_tables.lock().remove(table_name);
    }

    /// Marks an incomplete `OwnerNotificationKind` in `OwnerNotificationDelivery`.
    pub fn mark_kind_pending(&self, kind: OwnerNotificationKind) {
        self.pending_kinds.lock().insert(kind.as_str().to_string());
    }

    /// Clears a previously marked pending kind.
    pub fn clear_kind_pending(&self, kind: OwnerNotificationKind) {
        self.pending_kinds.lock().remove(kind.as_str());
    }

    /// Simulates a database error on the probe query (verifying fail-open dispatch).
    pub fn set_fail_probe(&self, fail: bool) {
        self.fail_probe.store(fail, Ordering::SeqCst);
    }

    /// Returns the last SQL string executed by `run_probe`.
    pub fn last_sql(&self) -> Option<String> {
        self.last_sql.lock().clone()
    }
}

#[async_trait]
impl OwnerProbeRunner for InMemoryOwnerProbeRunner {
    async fn run_probe(
        &self,
        probe: &OwnerNotificationProbe,
    ) -> Result<Vec<OwnerProbeRow>, OwnerDispatchError> {
        *self.last_sql.lock() = Some(probe.sql.clone());
        if self.fail_probe.load(Ordering::SeqCst) {
            return Err(OwnerDispatchError::ProbeFailed(
                "simulated postgres probe failure".to_string(),
            ));
        }

        let pending_tables = self.pending_tables.lock().clone();
        let pending_kinds = self.pending_kinds.lock().clone();
        let mut out = Vec::new();

        for kind in pending_kinds {
            out.push(OwnerProbeRow {
                source: None,
                kind: Some(kind),
            });
        }

        // Match each `SELECT <idx>::integer ... FROM "<table>" AS "pending"` branch.
        for (idx, line) in probe.sql.split("\nUNION ALL\n").skip(1).enumerate() {
            for table in &pending_tables {
                let needle = format!("FROM \"{table}\" AS \"pending\"");
                if line.contains(&needle) {
                    out.push(OwnerProbeRow {
                        source: i32::try_from(idx).ok(),
                        kind: None,
                    });
                    break;
                }
            }
        }

        Ok(out)
    }
}

/// Optional product feature gate (`isOwnerWorkOff`) filtering out jobs whose product is disabled.
#[async_trait]
pub trait OwnerProductGate: Send + Sync + fmt::Debug {
    /// Returns `true` when every product owning `table_name` is disabled on this server.
    async fn is_table_off(&self, table_name: &str) -> Result<bool, String>;
}

/// Default [`OwnerProductGate`] with all products enabled.
#[derive(Debug, Default)]
pub struct AllProductsEnabledGate;

#[async_trait]
impl OwnerProductGate for AllProductsEnabledGate {
    async fn is_table_off(&self, _table_name: &str) -> Result<bool, String> {
        Ok(false)
    }
}

/// Configurable in-memory [`OwnerProductGate`] for testing product-off skipping & fail-open.
#[derive(Debug, Default)]
pub struct InMemoryProductGate {
    off_tables: Mutex<BTreeSet<String>>,
    fail_tables: Mutex<BTreeSet<String>>,
}

impl InMemoryProductGate {
    /// Creates an empty gate (all tables enabled).
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `table_name` as switched off.
    pub fn set_off(&self, table_name: impl Into<String>) {
        self.off_tables.lock().insert(table_name.into());
    }

    /// Marks `table_name` to return an error (testing fail-open behavior).
    pub fn set_fail(&self, table_name: impl Into<String>) {
        self.fail_tables.lock().insert(table_name.into());
    }
}

#[async_trait]
impl OwnerProductGate for InMemoryProductGate {
    async fn is_table_off(&self, table_name: &str) -> Result<bool, String> {
        if self.fail_tables.lock().contains(table_name) {
            return Err(format!("product gate check failed for {table_name}"));
        }
        Ok(self.off_tables.lock().contains(table_name))
    }
}

/// Sink used by [`OwnerNotificationDispatcher`] to bulk-enqueue due owner notification jobs.
#[async_trait]
pub trait OwnerJobEnqueuer: Send + Sync + fmt::Debug {
    /// Enqueues a batch of jobs (already chunked to at most [`MAX_JOBS_PER_BULK_ADD`]).
    /// Returns the number of newly inserted jobs (excluding active idempotency-key duplicates).
    async fn enqueue_batch(&self, jobs: &[EnqueueJob]) -> Result<usize, OwnerDispatchError>;
}

/// Result of one `OwnerNotifications:Dispatch` cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerDispatchOutcome {
    /// Jobs identified as having pending rows or incomplete deliveries (after product gate).
    pub dispatched_jobs: Vec<String>,
    /// Number of newly queued jobs accepted (deduplicated against in-flight/queued runs).
    pub newly_enqueued: usize,
    /// Number of `enqueue_batch` calls issued (chunked at 1000).
    pub batch_count: usize,
    /// `true` if the SQL probe failed and dispatcher fell back to queueing all registered jobs.
    pub fell_back_to_all: bool,
}

/// Coordinator executing the single-SQL `OwnerNotifications:Dispatch` pass across all
/// registered owner notification jobs.
pub struct OwnerNotificationDispatcher {
    jobs: Vec<DispatchedOwnerNotificationJob>,
    probe_runner: Arc<dyn OwnerProbeRunner>,
    product_gate: Arc<dyn OwnerProductGate>,
}

impl fmt::Debug for OwnerNotificationDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnerNotificationDispatcher")
            .field("job_count", &self.jobs.len())
            .finish()
    }
}

impl OwnerNotificationDispatcher {
    /// Creates a dispatcher initialized with all 65 built-in OneUptime owner notification jobs.
    pub fn with_default_jobs(probe_runner: Arc<dyn OwnerProbeRunner>) -> Self {
        Self {
            jobs: all_owner_notification_jobs(),
            probe_runner,
            product_gate: Arc::new(AllProductsEnabledGate),
        }
    }

    /// Creates a dispatcher with custom jobs and an optional product gate.
    pub fn new(
        jobs: Vec<DispatchedOwnerNotificationJob>,
        probe_runner: Arc<dyn OwnerProbeRunner>,
        product_gate: Arc<dyn OwnerProductGate>,
    ) -> Self {
        Self {
            jobs,
            probe_runner,
            product_gate,
        }
    }

    /// Returns all registered dispatched owner notification jobs.
    pub fn jobs(&self) -> &[DispatchedOwnerNotificationJob] {
        &self.jobs
    }

    /// Builds the single-SQL probe for `now` without executing it.
    pub fn build_probe(&self, now: DateTime<Utc>) -> OwnerNotificationProbe {
        build_owner_notification_probe(&self.jobs, now)
    }

    /// Executes one minute's dispatch pass: runs the single SQL probe, filters off products,
    /// and bulk-enqueues only pending jobs with `idempotency_key = "owner-notification-run-<jobName>"`
    /// and high LIFO priority.
    pub async fn dispatch(
        &self,
        now: DateTime<Utc>,
        enqueuer: &dyn OwnerJobEnqueuer,
    ) -> Result<OwnerDispatchOutcome, OwnerDispatchError> {
        if self.jobs.is_empty() {
            return Ok(OwnerDispatchOutcome {
                dispatched_jobs: Vec::new(),
                newly_enqueued: 0,
                batch_count: 0,
                fell_back_to_all: false,
            });
        }

        let probe = self.build_probe(now);
        let (candidate_jobs, fell_back_to_all) = match self.probe_runner.run_probe(&probe).await {
            Ok(rows) => {
                let mut matched_names: HashSet<String> = HashSet::new();
                let mut pending_kinds: HashSet<String> = HashSet::new();

                for row in rows {
                    if let Some(src) = row.source {
                        if let Ok(idx) = usize::try_from(src) {
                            if let Some(name) = probe.source_jobs.get(idx) {
                                matched_names.insert(name.clone());
                            }
                        }
                    }
                    if let Some(kind) = row.kind {
                        pending_kinds.insert(kind);
                    }
                }

                let selected: Vec<&DispatchedOwnerNotificationJob> = self
                    .jobs
                    .iter()
                    .filter(|job| {
                        matched_names.contains(&job.job_name)
                            || job.kinds.iter().any(|k| pending_kinds.contains(k.as_str()))
                    })
                    .collect();
                (selected, false)
            }
            Err(err) => {
                tracing::error!(
                    "{OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME}: probe failed ({err}); falling back to dispatching all registered owner jobs"
                );
                (self.jobs.iter().collect(), true)
            }
        };

        // Filter out jobs whose owning product is switched off (fail-open on gate error).
        let mut to_run: Vec<&DispatchedOwnerNotificationJob> = Vec::new();
        for job in candidate_jobs {
            if let Some(table) = &job.product_gate_table {
                match self.product_gate.is_table_off(table).await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(err) => {
                        tracing::error!(
                            "Product gate check failed for '{}' on table '{table}': {err}; dispatching job fail-open",
                            job.job_name
                        );
                    }
                }
            }
            to_run.push(job);
        }

        let minute_bucket = now.timestamp() / 60;
        let enqueue_inputs: Vec<EnqueueJob> = to_run
            .iter()
            .map(|job| {
                let run_key = owner_notification_run_key(&job.job_name);
                let mut ej = EnqueueJob::new(
                    job.queue_name.as_str(),
                    json!({
                        "jobName": job.job_name,
                        "isScheduledRun": false,
                        "dispatchedBy": OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
                        "minuteBucket": minute_bucket,
                    }),
                );
                ej.priority = OWNER_NOTIFICATION_LIFO_PRIORITY;
                ej.max_attempts = 1;
                ej.idempotency_key = Some(run_key);
                ej
            })
            .collect();

        let mut newly_enqueued = 0usize;
        let mut batch_count = 0usize;
        for chunk in enqueue_inputs.chunks(MAX_JOBS_PER_BULK_ADD) {
            batch_count += 1;
            newly_enqueued += enqueuer.enqueue_batch(chunk).await?;
        }

        Ok(OwnerDispatchOutcome {
            dispatched_jobs: to_run.into_iter().map(|j| j.job_name.clone()).collect(),
            newly_enqueued,
            batch_count,
            fell_back_to_all,
        })
    }
}

fn owner_added_job(
    job_name: &'static str,
    registration_kind: OwnerJobRegistrationKind,
    kind: OwnerNotificationKind,
    team_table: &'static str,
    user_table: &'static str,
    product_gate_table: Option<&'static str>,
) -> DispatchedOwnerNotificationJob {
    DispatchedOwnerNotificationJob {
        job_name: job_name.to_string(),
        queue_name: QueueName::Worker,
        registration_kind,
        kinds: vec![kind],
        probes: vec![
            OwnerTableProbe {
                table_name: team_table,
                predicate: OwnerTablePredicate::BoolColumnFalse {
                    column: "isOwnerNotified",
                },
            },
            OwnerTableProbe {
                table_name: user_table,
                predicate: OwnerTablePredicate::BoolColumnFalse {
                    column: "isOwnerNotified",
                },
            },
        ],
        product_gate_table: product_gate_table.map(ToString::to_string),
    }
}

fn single_table_owner_job(
    job_name: &'static str,
    kind: OwnerNotificationKind,
    table_name: &'static str,
    predicate: OwnerTablePredicate,
) -> DispatchedOwnerNotificationJob {
    DispatchedOwnerNotificationJob {
        job_name: job_name.to_string(),
        queue_name: QueueName::Worker,
        registration_kind: OwnerJobRegistrationKind::ExplicitRunCron,
        kinds: vec![kind],
        probes: vec![OwnerTableProbe {
            table_name,
            predicate,
        }],
        product_gate_table: None,
    }
}

/// Returns all **65** owner notification jobs dispatched by `OwnerNotifications:Dispatch`
/// (38 explicit `RunCron` jobs + 27 `ResourceOwnersAdded` wrapper jobs), with exact
/// Postgres table names, predicates, and `OwnerNotificationKind`s.
pub fn all_owner_notification_jobs() -> Vec<DispatchedOwnerNotificationJob> {
    let mut jobs = explicit_incident_alert_owner_jobs();
    jobs.extend(explicit_other_owner_jobs());
    jobs.extend(resource_owners_added_jobs());
    jobs
}

fn explicit_incident_alert_owner_jobs() -> Vec<DispatchedOwnerNotificationJob> {
    vec![
        // IncidentOwner (5)
        DispatchedOwnerNotificationJob {
            job_name: "IncidentOwner:SendCreatedResourceEmail".to_string(),
            queue_name: QueueName::Worker,
            registration_kind: OwnerJobRegistrationKind::ExplicitRunCron,
            kinds: vec![OwnerNotificationKind::IncidentCreated],
            probes: vec![
                OwnerTableProbe {
                    table_name: "Incident",
                    predicate: OwnerTablePredicate::CreatedBeforeHold {
                        column: "isOwnerNotifiedOfResourceCreation",
                    },
                },
                OwnerTableProbe {
                    table_name: "Incident",
                    predicate: OwnerTablePredicate::HeldBeforeMax,
                },
            ],
            product_gate_table: None,
        },
        DispatchedOwnerNotificationJob {
            job_name: "IncidentOwner:SendsNotePostedEmail".to_string(),
            queue_name: QueueName::Worker,
            registration_kind: OwnerJobRegistrationKind::ExplicitRunCron,
            kinds: vec![
                OwnerNotificationKind::IncidentPublicNotePosted,
                OwnerNotificationKind::IncidentInternalNotePosted,
            ],
            probes: vec![
                OwnerTableProbe {
                    table_name: "IncidentPublicNote",
                    predicate: OwnerTablePredicate::PublishedBoolColumnFalse {
                        column: "isOwnerNotified",
                    },
                },
                OwnerTableProbe {
                    table_name: "IncidentInternalNote",
                    predicate: OwnerTablePredicate::BoolColumnFalse {
                        column: "isOwnerNotified",
                    },
                },
            ],
            product_gate_table: None,
        },
        owner_added_job(
            "IncidentOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::IncidentOwnerAdded,
            "IncidentOwnerTeam",
            "IncidentOwnerUser",
            None,
        ),
        single_table_owner_job(
            "IncidentOwner:SendStateChangeEmail",
            OwnerNotificationKind::IncidentStateChanged,
            "IncidentStateTimeline",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotified",
            },
        ),
        single_table_owner_job(
            "IncidentOwner:SendUnresolvedReminderNotification",
            OwnerNotificationKind::IncidentReminder,
            "Incident",
            OwnerTablePredicate::ReminderDue,
        ),
        // IncidentMember (1)
        single_table_owner_job(
            "IncidentMember:SendMemberAddedEmail",
            OwnerNotificationKind::IncidentMemberAdded,
            "IncidentMember",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isMemberNotified",
            },
        ),
        // AlertOwner (5)
        DispatchedOwnerNotificationJob {
            job_name: "AlertOwner:SendCreatedResourceEmail".to_string(),
            queue_name: QueueName::Worker,
            registration_kind: OwnerJobRegistrationKind::ExplicitRunCron,
            kinds: vec![OwnerNotificationKind::AlertCreated],
            probes: vec![
                OwnerTableProbe {
                    table_name: "Alert",
                    predicate: OwnerTablePredicate::CreatedBeforeHold {
                        column: "isOwnerNotifiedOfAlertCreation",
                    },
                },
                OwnerTableProbe {
                    table_name: "Alert",
                    predicate: OwnerTablePredicate::HeldBeforeMax,
                },
            ],
            product_gate_table: None,
        },
        single_table_owner_job(
            "AlertOwner:SendsNotePostedEmail",
            OwnerNotificationKind::AlertInternalNotePosted,
            "AlertInternalNote",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotified",
            },
        ),
        owner_added_job(
            "AlertOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::AlertOwnerAdded,
            "AlertOwnerTeam",
            "AlertOwnerUser",
            None,
        ),
        single_table_owner_job(
            "AlertOwner:SendStateChangeEmail",
            OwnerNotificationKind::AlertStateChanged,
            "AlertStateTimeline",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotified",
            },
        ),
        single_table_owner_job(
            "AlertOwner:SendUnresolvedReminderNotification",
            OwnerNotificationKind::AlertReminder,
            "Alert",
            OwnerTablePredicate::ReminderDue,
        ),
        // IncidentEpisodeOwner (5)
        single_table_owner_job(
            "IncidentEpisodeOwner:SendCreatedResourceEmail",
            OwnerNotificationKind::IncidentEpisodeCreated,
            "IncidentEpisode",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotifiedOfEpisodeCreation",
            },
        ),
        single_table_owner_job(
            "IncidentEpisodeOwner:SendIncidentAddedEmail",
            OwnerNotificationKind::IncidentEpisodeIncidentAdded,
            "IncidentEpisodeMember",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotifiedOfIncidentAdded",
            },
        ),
        DispatchedOwnerNotificationJob {
            job_name: "IncidentEpisodeOwner:SendsNotePostedEmail".to_string(),
            queue_name: QueueName::Worker,
            registration_kind: OwnerJobRegistrationKind::ExplicitRunCron,
            kinds: vec![
                OwnerNotificationKind::IncidentEpisodePublicNotePosted,
                OwnerNotificationKind::IncidentEpisodeInternalNotePosted,
            ],
            probes: vec![
                OwnerTableProbe {
                    table_name: "IncidentEpisodePublicNote",
                    predicate: OwnerTablePredicate::PublishedBoolColumnFalse {
                        column: "isOwnerNotified",
                    },
                },
                OwnerTableProbe {
                    table_name: "IncidentEpisodeInternalNote",
                    predicate: OwnerTablePredicate::BoolColumnFalse {
                        column: "isOwnerNotified",
                    },
                },
            ],
            product_gate_table: None,
        },
        owner_added_job(
            "IncidentEpisodeOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::IncidentEpisodeOwnerAdded,
            "IncidentEpisodeOwnerTeam",
            "IncidentEpisodeOwnerUser",
            None,
        ),
        single_table_owner_job(
            "IncidentEpisodeOwner:SendStateChangeEmail",
            OwnerNotificationKind::IncidentEpisodeStateChanged,
            "IncidentEpisodeStateTimeline",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotified",
            },
        ),
        // AlertEpisodeOwner (5)
        single_table_owner_job(
            "AlertEpisodeOwner:SendCreatedResourceEmail",
            OwnerNotificationKind::AlertEpisodeCreated,
            "AlertEpisode",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotifiedOfEpisodeCreation",
            },
        ),
        single_table_owner_job(
            "AlertEpisodeOwner:SendAlertAddedEmail",
            OwnerNotificationKind::AlertEpisodeAlertAdded,
            "AlertEpisodeMember",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotifiedOfAlertAdded",
            },
        ),
        single_table_owner_job(
            "AlertEpisodeOwner:SendsNotePostedEmail",
            OwnerNotificationKind::AlertEpisodeInternalNotePosted,
            "AlertEpisodeInternalNote",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotified",
            },
        ),
        owner_added_job(
            "AlertEpisodeOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::AlertEpisodeOwnerAdded,
            "AlertEpisodeOwnerTeam",
            "AlertEpisodeOwnerUser",
            None,
        ),
        single_table_owner_job(
            "AlertEpisodeOwner:SendStateChangeEmail",
            OwnerNotificationKind::AlertEpisodeStateChanged,
            "AlertEpisodeStateTimeline",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotified",
            },
        ),
    ]
}

fn explicit_other_owner_jobs() -> Vec<DispatchedOwnerNotificationJob> {
    vec![
        // ScheduledMaintenanceOwner (5)
        single_table_owner_job(
            "ScheduledMaintenanceOwner:SendCreatedResourceEmail",
            OwnerNotificationKind::ScheduledMaintenanceCreated,
            "ScheduledMaintenance",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotifiedOfResourceCreation",
            },
        ),
        DispatchedOwnerNotificationJob {
            job_name: "ScheduledMaintenanceOwner:SendsNotePostedEmail".to_string(),
            queue_name: QueueName::Worker,
            registration_kind: OwnerJobRegistrationKind::ExplicitRunCron,
            kinds: vec![
                OwnerNotificationKind::ScheduledMaintenancePublicNotePosted,
                OwnerNotificationKind::ScheduledMaintenanceInternalNotePosted,
            ],
            probes: vec![
                OwnerTableProbe {
                    table_name: "ScheduledMaintenancePublicNote",
                    predicate: OwnerTablePredicate::PublishedBoolColumnFalse {
                        column: "isOwnerNotified",
                    },
                },
                OwnerTableProbe {
                    table_name: "ScheduledMaintenanceInternalNote",
                    predicate: OwnerTablePredicate::BoolColumnFalse {
                        column: "isOwnerNotified",
                    },
                },
            ],
            product_gate_table: None,
        },
        owner_added_job(
            "ScheduledMaintenanceOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::ScheduledMaintenanceOwnerAdded,
            "ScheduledMaintenanceOwnerTeam",
            "ScheduledMaintenanceOwnerUser",
            None,
        ),
        single_table_owner_job(
            "ScheduledMaintenanceOwner:SendStateChangeEmail",
            OwnerNotificationKind::ScheduledMaintenanceStateChanged,
            "ScheduledMaintenanceStateTimeline",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotified",
            },
        ),
        single_table_owner_job(
            "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification",
            OwnerNotificationKind::ScheduledMaintenanceReminder,
            "ScheduledMaintenance",
            OwnerTablePredicate::ReminderDue,
        ),
        // MonitorOwner (3)
        single_table_owner_job(
            "MonitorOwner:SendCreatedResourceEmail",
            OwnerNotificationKind::MonitorCreated,
            "Monitor",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotifiedOfResourceCreation",
            },
        ),
        owner_added_job(
            "MonitorOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::MonitorOwnerAdded,
            "MonitorOwnerTeam",
            "MonitorOwnerUser",
            None,
        ),
        single_table_owner_job(
            "MonitorOwner:SendStatusChangeEmail",
            OwnerNotificationKind::MonitorStatusChanged,
            "MonitorStatusTimeline",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotified",
            },
        ),
        // StatusPageOwner (3)
        single_table_owner_job(
            "StatusPageOwner:SendAnnouncementCreatedEmail",
            OwnerNotificationKind::StatusPageAnnouncementCreated,
            "StatusPageAnnouncement",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotified",
            },
        ),
        single_table_owner_job(
            "StatusPageOwner:SendCreatedResourceEmail",
            OwnerNotificationKind::StatusPageCreated,
            "StatusPage",
            OwnerTablePredicate::BoolColumnFalse {
                column: "isOwnerNotifiedOfResourceCreation",
            },
        ),
        owner_added_job(
            "StatusPageOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::StatusPageOwnerAdded,
            "StatusPageOwnerTeam",
            "StatusPageOwnerUser",
            None,
        ),
        // AIAgentOwner, ProbeOwner, SloOwners, DataAssetOwner, DataPipelineOwner, DataStoreOwner (6)
        owner_added_job(
            "AIAgentOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::AIAgentOwnerAdded,
            "AIAgentOwnerTeam",
            "AIAgentOwnerUser",
            None,
        ),
        owner_added_job(
            "ProbeOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::ProbeOwnerAdded,
            "ProbeOwnerTeam",
            "ProbeOwnerUser",
            None,
        ),
        owner_added_job(
            "SloOwners:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::ServiceLevelObjectiveOwnerAdded,
            "ServiceLevelObjectiveOwnerTeam",
            "ServiceLevelObjectiveOwnerUser",
            None,
        ),
        owner_added_job(
            "DataAssetOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::DataAssetOwnerAdded,
            "DataAssetOwnerTeam",
            "DataAssetOwnerUser",
            Some("DataAssetOwnerUser"),
        ),
        owner_added_job(
            "DataPipelineOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::DataPipelineOwnerAdded,
            "DataPipelineOwnerTeam",
            "DataPipelineOwnerUser",
            Some("DataPipelineOwnerUser"),
        ),
        owner_added_job(
            "DataStoreOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ExplicitRunCron,
            OwnerNotificationKind::DataStoreOwnerAdded,
            "DataStoreOwnerTeam",
            "DataStoreOwnerUser",
            Some("DataStoreOwnerUser"),
        ),
    ]
}

fn resource_owners_added_jobs() -> Vec<DispatchedOwnerNotificationJob> {
    vec![
        owner_added_job(
            "CephClusterOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::CephClusterOwnerAdded,
            "CephClusterOwnerTeam",
            "CephClusterOwnerUser",
            Some("CephClusterOwnerUser"),
        ),
        owner_added_job(
            "CloudResourceOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::CloudResourceOwnerAdded,
            "CloudResourceOwnerTeam",
            "CloudResourceOwnerUser",
            Some("CloudResourceOwnerUser"),
        ),
        owner_added_job(
            "DashboardOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::DashboardOwnerAdded,
            "DashboardOwnerTeam",
            "DashboardOwnerUser",
            Some("DashboardOwnerUser"),
        ),
        owner_added_job(
            "DatabaseServerOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::DatabaseServerOwnerAdded,
            "DatabaseServerOwnerTeam",
            "DatabaseServerOwnerUser",
            Some("DatabaseServerOwnerUser"),
        ),
        owner_added_job(
            "DockerHostOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::DockerHostOwnerAdded,
            "DockerHostOwnerTeam",
            "DockerHostOwnerUser",
            Some("DockerHostOwnerUser"),
        ),
        owner_added_job(
            "DockerSwarmClusterOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::DockerSwarmClusterOwnerAdded,
            "DockerSwarmClusterOwnerTeam",
            "DockerSwarmClusterOwnerUser",
            Some("DockerSwarmClusterOwnerUser"),
        ),
        owner_added_job(
            "HostOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::HostOwnerAdded,
            "HostOwnerTeam",
            "HostOwnerUser",
            Some("HostOwnerUser"),
        ),
        owner_added_job(
            "IncomingCallPolicyOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::IncomingCallPolicyOwnerAdded,
            "IncomingCallPolicyOwnerTeam",
            "IncomingCallPolicyOwnerUser",
            Some("IncomingCallPolicyOwnerUser"),
        ),
        owner_added_job(
            "IoTFleetOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::IoTFleetOwnerAdded,
            "IoTFleetOwnerTeam",
            "IoTFleetOwnerUser",
            Some("IoTFleetOwnerUser"),
        ),
        owner_added_job(
            "KubernetesClusterOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::KubernetesClusterOwnerAdded,
            "KubernetesClusterOwnerTeam",
            "KubernetesClusterOwnerUser",
            Some("KubernetesClusterOwnerUser"),
        ),
        owner_added_job(
            "MessageQueueOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::MessageQueueOwnerAdded,
            "MessageQueueOwnerTeam",
            "MessageQueueOwnerUser",
            Some("MessageQueueOwnerUser"),
        ),
        owner_added_job(
            "MonitorGroupOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::MonitorGroupOwnerAdded,
            "MonitorGroupOwnerTeam",
            "MonitorGroupOwnerUser",
            Some("MonitorGroupOwnerUser"),
        ),
        owner_added_job(
            "NetworkDeviceOwner:SendOwnerAddedEmail",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::NetworkDeviceOwnerAdded,
            "NetworkDeviceOwnerTeam",
            "NetworkDeviceOwnerUser",
            Some("NetworkDeviceOwnerUser"),
        ),
        owner_added_job(
            "OnCallDutyPolicyOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::OnCallDutyPolicyOwnerAdded,
            "OnCallDutyPolicyOwnerTeam",
            "OnCallDutyPolicyOwnerUser",
            Some("OnCallDutyPolicyOwnerUser"),
        ),
        owner_added_job(
            "OnCallDutyPolicyScheduleOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::OnCallDutyPolicyScheduleOwnerAdded,
            "OnCallDutyPolicyScheduleOwnerTeam",
            "OnCallDutyPolicyScheduleOwnerUser",
            Some("OnCallDutyPolicyScheduleOwnerUser"),
        ),
        owner_added_job(
            "OpenStackCloudOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::OpenStackCloudOwnerAdded,
            "OpenStackCloudOwnerTeam",
            "OpenStackCloudOwnerUser",
            Some("OpenStackCloudOwnerUser"),
        ),
        owner_added_job(
            "PodmanHostOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::PodmanHostOwnerAdded,
            "PodmanHostOwnerTeam",
            "PodmanHostOwnerUser",
            Some("PodmanHostOwnerUser"),
        ),
        owner_added_job(
            "ProxmoxClusterOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::ProxmoxClusterOwnerAdded,
            "ProxmoxClusterOwnerTeam",
            "ProxmoxClusterOwnerUser",
            Some("ProxmoxClusterOwnerUser"),
        ),
        owner_added_job(
            "RumApplicationOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::RumApplicationOwnerAdded,
            "RumApplicationOwnerTeam",
            "RumApplicationOwnerUser",
            Some("RumApplicationOwnerUser"),
        ),
        owner_added_job(
            "RunbookOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::RunbookOwnerAdded,
            "RunbookOwnerTeam",
            "RunbookOwnerUser",
            Some("RunbookOwnerUser"),
        ),
        owner_added_job(
            "RunnerOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::RunnerOwnerAdded,
            "RunnerOwnerTeam",
            "RunnerOwnerUser",
            Some("RunnerOwnerUser"),
        ),
        owner_added_job(
            "ServerlessFunctionOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::ServerlessFunctionOwnerAdded,
            "ServerlessFunctionOwnerTeam",
            "ServerlessFunctionOwnerUser",
            Some("ServerlessFunctionOwnerUser"),
        ),
        owner_added_job(
            "ServiceOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::ServiceOwnerAdded,
            "ServiceOwnerTeam",
            "ServiceOwnerUser",
            Some("ServiceOwnerUser"),
        ),
        owner_added_job(
            "StorageArrayOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::StorageArrayOwnerAdded,
            "StorageArrayOwnerTeam",
            "StorageArrayOwnerUser",
            Some("StorageArrayOwnerUser"),
        ),
        owner_added_job(
            "VMwareVCenterOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::VMwareVCenterOwnerAdded,
            "VMwareVCenterOwnerTeam",
            "VMwareVCenterOwnerUser",
            Some("VMwareVCenterOwnerUser"),
        ),
        owner_added_job(
            "WorkflowOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::WorkflowOwnerAdded,
            "WorkflowOwnerTeam",
            "WorkflowOwnerUser",
            Some("WorkflowOwnerUser"),
        ),
        owner_added_job(
            "XcpNgPoolOwner:SendOwnerAddedNotification",
            OwnerJobRegistrationKind::ResourceOwnersAdded,
            OwnerNotificationKind::XcpNgPoolOwnerAdded,
            "XcpNgPoolOwnerTeam",
            "XcpNgPoolOwnerUser",
            Some("XcpNgPoolOwnerUser"),
        ),
    ]
}
