//! `InstanceHealth:EvaluateInstanceCapacity` (`#14052`, matching Node's
//! `App/FeatureSet/Workers/Jobs/InstanceHealth/EvaluateInstanceCapacity.ts`,
//! `Common/Server/Utils/InstanceHealth/{InstanceCapacity,InstanceCapacitySamples,InstanceHealthNotification,InstanceHealthLock,OwnCheckRuns}.ts`,
//! and `Common/Types/InstanceCapacity/*`).
//!
//! Runs every 5 minutes on `WorkerCritical`:
//! 1. Takes a single-writer distributed lease (`instance-health-job-lease-oneuptime:instance-health:instance-capacity`, 20m TTL).
//! 2. Reads the latest `InstanceHealthLog` per check and partner stream (`toldElsewhere` dedupe).
//! 3. Reads all 6 capacity checks with 10s per-datastore fail-open timeouts:
//!    - `valkey-memory` (`ValkeyCapacityNotification`)
//!    - `queue-backlog` (`QueueBacklogNotification`) over PostgreSQL `ou_jobs`
//!    - `postgres-connections` (`PostgresConnectionCapacityNotification`), reading
//!      PgBouncer's `"pgbouncer"` console pools twice a second apart when behind PgBouncer
//!    - `postgres-disk` (`PostgresDiskCapacityNotification`, gated on `POSTGRES_VOLUME_SIZE_BYTES`)
//!    - `clickhouse-disk` (`ClickHouseCapacityNotification`, gated on `GlobalConfig`, with 14-day growth forecast)
//!    - `probe-backlog` (`ProbeBacklogNotification`)
//! 4. Drives the `InstanceHealthLog` hysteresis + 60m retry cooldown + critical
//!    escalation + `toldElsewhere` + resolved recovery state machine, emailing
//!    every active master admin in their own account language with
//!    `InstanceCapacityWarning.hbs` (or `SimpleMessage.hbs` on recovery) and
//!    storing `messageTemplate`/`messageValues` on every log entry.
//! 5. Records hourly `InstanceCapacitySample` rows (55m throttle per `(check, scope)`)
//!    and prunes samples older than 400 days (up to 10 batches of 1000).
//! 6. Stamps the dead-man's-switch key `"own-check-last-run-instance-capacity"` (7d TTL).

mod notifications;
mod readers;
#[cfg(test)]
mod tests;
pub mod words;

pub use notifications::*;
pub use readers::*;

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::ChannelDispatcher;
use chrono::{DateTime, Utc};
use ou_cache::AtomicCacheBackend;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::time::Duration;
use uuid::Uuid;

/// Distributed lease key (`instance-health-job-lease-oneuptime:instance-health:instance-capacity`).
pub const INSTANCE_CAPACITY_LEASE_KEY: &str =
    "instance-health-job-lease-oneuptime:instance-health:instance-capacity";
/// Lease TTL: 20 minutes (exceeds 15-minute job timeout).
pub(super) const INSTANCE_CAPACITY_LEASE_TTL: Duration = Duration::from_secs(20 * 60);

/// Dead-man's-switch key matching Node's `OwnCheckRuns.record(OwnCheck.InstanceCapacity)`.
pub const OWN_CHECK_INSTANCE_CAPACITY_KEY: &str = ou_admin::own_work::INSTANCE_CAPACITY_RUN_KEY;
pub(super) const OWN_CHECK_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub(super) const READ_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const RETRY_COOLDOWN_MINUTES: i64 = 60;
pub(super) const SAMPLE_THROTTLE_MINUTES: i64 = 55;
pub(super) const SAMPLE_RETENTION_DAYS: i64 = 400;
pub(super) const DELETE_BATCH_SIZE: i64 = 1000;
pub(super) const DELETE_MAX_BATCHES: usize = 10;
pub(super) const FORECAST_HISTORY_DAYS: i64 = 14;
pub(super) const FORECAST_MIN_CHANGES: usize = 3;
pub(super) const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Exact queues scanned by `queue-backlog` (`INSTANCE_CAPACITY_QUEUES`).
pub(super) const INSTANCE_CAPACITY_QUEUES: [&str; 7] = [
    "Telemetry",
    "MonitorIngest",
    "Worker",
    "WorkerCritical",
    "WorkerNotifications",
    "TelemetryMonitorEvaluation",
    "RecordCreatedFollowUp",
];

pub(super) const QUEUE_DEFAULT_NEAR_MS: f64 = 10.0 * 60.0 * 1000.0; // 10 min

/// Capacity state of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityState {
    /// Within healthy operating headroom.
    Healthy,
    /// Exceeded near-limit threshold (or remained above hysteresis recovery threshold).
    NearLimit,
    /// Datastore unreadable or check not applicable.
    Unknown,
}

/// One of the 6 instance capacity checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CapacityCheckKind {
    ValkeyMemory,
    QueueBacklog,
    PostgresConnections,
    PostgresDisk,
    ClickHouseDisk,
    ProbeBacklog,
}

impl CapacityCheckKind {
    /// All 6 capacity checks in evaluation order.
    pub const ALL: [Self; 6] = [
        Self::ValkeyMemory,
        Self::QueueBacklog,
        Self::PostgresConnections,
        Self::PostgresDisk,
        Self::ClickHouseDisk,
        Self::ProbeBacklog,
    ];

    /// Stable check slug written to `InstanceCapacitySample.check`.
    pub const fn check_slug(self) -> &'static str {
        match self {
            Self::ValkeyMemory => "valkey-memory",
            Self::QueueBacklog => "queue-backlog",
            Self::PostgresConnections => "postgres-connections",
            Self::PostgresDisk => "postgres-disk",
            Self::ClickHouseDisk => "clickhouse-disk",
            Self::ProbeBacklog => "probe-backlog",
        }
    }

    /// `InstanceHealthLog.eventType` for this check.
    pub const fn event_type(self) -> &'static str {
        match self {
            Self::ValkeyMemory => "ValkeyCapacityNotification",
            Self::QueueBacklog => "QueueBacklogNotification",
            Self::PostgresConnections => "PostgresConnectionCapacityNotification",
            Self::PostgresDisk => "PostgresDiskCapacityNotification",
            Self::ClickHouseDisk => "ClickHouseCapacityNotification",
            Self::ProbeBacklog => "ProbeBacklogNotification",
        }
    }

    /// Enterprise partner `eventType` for `toldElsewhere` deduplication.
    pub const fn partner_event_type(self) -> Option<&'static str> {
        match self {
            Self::ValkeyMemory => Some("RedisMemoryNotification"),
            Self::PostgresConnections => Some("PostgresConnectionSaturationNotification"),
            Self::PostgresDisk => Some("PostgresStorageNotification"),
            Self::QueueBacklog | Self::ClickHouseDisk | Self::ProbeBacklog => None,
        }
    }

    /// Human-readable title used in email detail rows & recovery subject.
    pub const fn title(self) -> &'static str {
        match self {
            Self::ValkeyMemory => "Valkey memory",
            Self::QueueBacklog => "Background jobs",
            Self::PostgresConnections => "PostgreSQL connections",
            Self::PostgresDisk => "PostgreSQL disk",
            Self::ClickHouseDisk => "ClickHouse disk",
            Self::ProbeBacklog => "Global probes",
        }
    }

    /// Default remediation setting guidance.
    pub const fn default_remediation(self) -> &'static str {
        match self {
            Self::ValkeyMemory => {
                "Raise Valkey's maxmemory limit or scale Valkey memory before writes are evicted or refused."
            }
            Self::QueueBacklog => {
                "Scale worker replicas or inspect failing jobs on the Queues page so background queues drain."
            }
            Self::PostgresConnections => {
                "Increase PostgreSQL max_connections or enable PgBouncer connection pooling."
            }
            Self::PostgresDisk => {
                "Expand the PostgreSQL data volume and update POSTGRES_VOLUME_SIZE_BYTES, or tighten retention."
            }
            Self::ClickHouseDisk => {
                "Expand ClickHouse storage, shorten telemetry retention, or enable ClickHouse data pruning."
            }
            Self::ProbeBacklog => {
                "Scale global probe replicas or increase probe concurrency so scheduled checks stay on time."
            }
        }
    }
}

/// Evaluation result of one capacity check.
#[derive(Debug, Clone)]
pub struct CapacityEvaluation {
    /// Which check produced this evaluation.
    pub kind: CapacityCheckKind,
    /// Whether notifications are enabled for this check (`false` only for ClickHouse when disabled).
    pub is_enabled: bool,
    /// `true` when the check is intentionally not applicable (e.g. `POSTGRES_VOLUME_SIZE_BYTES` unset, 0 global probes).
    pub is_not_applicable: bool,
    /// Current capacity state.
    pub state: CapacityState,
    /// Whether the condition crossed the critical fix line.
    pub is_critical: bool,
    /// Observed percentage (0..=100), if applicable.
    pub observed_percent: Option<f64>,
    /// Near-limit threshold percentage (integer), if applicable.
    pub threshold_percent: Option<i32>,
    /// Email subject (without `" on <HOST>"` suffix).
    pub subject: String,
    /// Human-readable measure sentence (`detail2Text`).
    pub measure: String,
    /// Optional forecast sentence (`detail3Text`).
    pub forecast: Option<String>,
    /// Limit explanation sentence (`Its limit:`).
    pub limit_summary: String,
    /// Setting remediation sentence (`The setting to change:` and `remediation`).
    pub remediation: String,
    /// Structured metadata stored on `InstanceHealthLog.metadata.capacityCheck`.
    pub metadata: Value,
    /// Canonical `ou_admin::instance_capacity::CapacityResult` used to render
    /// localized emails (`words`) and `InstanceHealthLog` `messageValues`.
    pub result: ou_admin::instance_capacity::CapacityResult,
}

/// One hourly sample reading to persist to `InstanceCapacitySample`.
#[derive(Debug, Clone)]
pub struct CapacitySampleReading {
    pub check: &'static str,
    pub scope: String,
    pub value: f64,
    pub limit: Option<f64>,
}

/// Latest `InstanceHealthLog` snapshot read before evaluating checks; the
/// Enterprise PostgreSQL and Valkey health checks read theirs with it too.
#[derive(Debug, Clone)]
pub struct LatestHealthLog {
    /// `NotificationActive`, `Running`, `Failed` or `Resolved`.
    pub status: String,
    /// When the entry was written.
    pub created_at: DateTime<Utc>,
    /// When a failed or pending delivery may be retried.
    pub next_check_at: Option<DateTime<Utc>>,
    /// The entry's metadata (`{}` when it has none).
    pub metadata: Value,
}

impl LatestHealthLog {
    /// Whether the notification is open and its admins were told.
    pub fn is_active(&self) -> bool {
        self.status == "NotificationActive"
    }

    /// Whether its delivery failed and may be retried after a cooldown.
    pub fn is_retryable_failure(&self) -> bool {
        self.status == "Failed"
    }

    /// Whether its delivery has started and not yet been recorded.
    pub fn is_pending_delivery(&self) -> bool {
        self.status == "Running"
    }

    pub(super) fn was_near_limit(&self) -> bool {
        self.is_active() || self.is_retryable_failure() || self.is_pending_delivery()
    }

    /// Whether it was opened without an email, another notification having told the admins.
    pub fn told_elsewhere(&self) -> bool {
        self.metadata
            .get("toldElsewhere")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub(super) fn notified_as_critical(&self) -> Option<bool> {
        self.metadata
            .get("notifiedAsCritical")
            .and_then(Value::as_bool)
    }

    pub(super) fn incident_started_at(&self) -> Option<DateTime<Utc>> {
        self.metadata
            .get("incidentStartedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
    }
}

/// Summary returned by [`evaluate_instance_capacity`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapacityEvaluationSummary {
    /// Number of capacity checks evaluated.
    pub checks_evaluated: u64,
    /// Number of `InstanceHealthLog` state transitions written.
    pub notifications_written: u64,
    /// Number of `InstanceCapacitySample` rows written.
    pub samples_written: u64,
    /// Number of expired `InstanceCapacitySample` rows pruned.
    pub samples_pruned: u64,
    /// Whether the distributed lease was skipped because another worker held it.
    pub skipped_lease: bool,
}

/// Executes `InstanceHealth:EvaluateInstanceCapacity` (`#14052`).
pub async fn evaluate_instance_capacity(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<CapacityEvaluationSummary, HandlerError> {
    if deadline.has_passed() {
        return Ok(CapacityEvaluationSummary::default());
    }

    let now = Utc::now();
    let holder_token = Uuid::new_v4().to_string();

    // 1. Acquire single-writer lease across replicas.
    if let Some(ref valkey) = deps.valkey {
        match valkey
            .set_if_absent(
                INSTANCE_CAPACITY_LEASE_KEY,
                holder_token.clone(),
                INSTANCE_CAPACITY_LEASE_TTL,
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!(
                    "Instance capacity evaluation skipped: lease held by another worker"
                );
                return Ok(CapacityEvaluationSummary {
                    skipped_lease: true,
                    ..CapacityEvaluationSummary::default()
                });
            }
            Err(err) => {
                return Err(HandlerError::Failed(format!(
                    "Failed to acquire instance capacity lease in Valkey: {err}"
                )));
            }
        }
    } else {
        if deps
            .cache
            .get(INSTANCE_CAPACITY_LEASE_KEY)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            return Ok(CapacityEvaluationSummary {
                skipped_lease: true,
                ..CapacityEvaluationSummary::default()
            });
        }
        let _ = deps
            .cache
            .set(
                INSTANCE_CAPACITY_LEASE_KEY,
                holder_token.clone(),
                INSTANCE_CAPACITY_LEASE_TTL,
            )
            .await;
    }

    let result = run_capacity_evaluation_under_lease(deps, deadline, now).await;

    // Always release lease on exit (compare-and-delete on Valkey).
    if let Some(ref valkey) = deps.valkey {
        let _ = valkey
            .delete_if_value(INSTANCE_CAPACITY_LEASE_KEY, &holder_token)
            .await;
    } else {
        let _ = deps.cache.delete(INSTANCE_CAPACITY_LEASE_KEY).await;
    }

    result
}

pub(super) async fn run_capacity_evaluation_under_lease(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<CapacityEvaluationSummary, HandlerError> {
    let mut summary = CapacityEvaluationSummary::default();

    // 2. Read latest InstanceHealthLog per check and per partner (abort on PG error so we never guess closed!).
    let mut latest_by_event: HashMap<&'static str, Option<LatestHealthLog>> = HashMap::new();
    for kind in CapacityCheckKind::ALL {
        let log = read_latest_health_log(&deps.pool, kind.event_type())
            .await
            .map_err(failed)?;
        latest_by_event.insert(kind.event_type(), log);
        if let Some(partner) = kind.partner_event_type() {
            let p_log = read_latest_health_log(&deps.pool, partner)
                .await
                .map_err(failed)?;
            latest_by_event.insert(partner, p_log);
        }
    }

    // 3. Evaluate all 6 capacity checks and collect hourly sample readings.
    let health_settings = ou_admin::HealthSettings::from_env(&deps.env, false);
    let mut evaluations: Vec<CapacityEvaluation> = Vec::with_capacity(CapacityCheckKind::ALL.len());
    let mut samples: Vec<CapacitySampleReading> = Vec::new();

    let was_near = |k: CapacityCheckKind| -> bool {
        latest_by_event
            .get(k.event_type())
            .and_then(|o| o.as_ref())
            .is_some_and(LatestHealthLog::was_near_limit)
    };

    if !deadline.has_passed() {
        let (ev, mut s) = read_valkey_memory_capacity(
            deps,
            &health_settings,
            now,
            was_near(CapacityCheckKind::ValkeyMemory),
        )
        .await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) = read_queue_backlog_capacity(
            deps,
            &health_settings,
            now,
            was_near(CapacityCheckKind::QueueBacklog),
        )
        .await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) = read_postgres_connections_capacity(
            deps,
            &health_settings,
            now,
            was_near(CapacityCheckKind::PostgresConnections),
        )
        .await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) = read_postgres_disk_capacity(
            deps,
            &health_settings,
            now,
            was_near(CapacityCheckKind::PostgresDisk),
        )
        .await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) = read_clickhouse_disk_capacity(
            deps,
            &health_settings,
            now,
            was_near(CapacityCheckKind::ClickHouseDisk),
        )
        .await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) = read_probe_backlog_capacity(
            deps,
            &health_settings,
            now,
            was_near(CapacityCheckKind::ProbeBacklog),
        )
        .await;
        evaluations.push(ev);
        samples.append(&mut s);
    }

    summary.checks_evaluated = u64::try_from(evaluations.len()).unwrap_or(0);

    // 4. Run InstanceHealthLog notification state machine per check (isolate per-check errors).
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    for eval in &evaluations {
        if deadline.has_passed() {
            break;
        }
        let latest = latest_by_event
            .get(eval.kind.event_type())
            .and_then(|o| o.as_ref());
        let told_elsewhere = eval.kind.partner_event_type().is_some_and(|partner| {
            latest_by_event
                .get(partner)
                .and_then(|o| o.as_ref())
                .is_some_and(|l| l.is_active() && !l.told_elsewhere())
        });

        match apply_health_notification_state_machine(
            deps,
            &dispatcher,
            eval,
            latest,
            told_elsewhere,
            now,
        )
        .await
        {
            Ok(wrote) => {
                if wrote {
                    summary.notifications_written += 1;
                }
            }
            Err(err) => {
                tracing::error!(
                    check = eval.kind.check_slug(),
                    error = %err,
                    "Instance capacity notification state machine failed for check"
                );
            }
        }
    }

    // 5. Record hourly samples & prune samples older than 400 days (best-effort; never fail emails).
    if !deadline.has_passed() {
        match record_and_prune_samples(&deps.pool, &samples, now).await {
            Ok((written, pruned)) => {
                summary.samples_written = written;
                summary.samples_pruned = pruned;
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to record or prune InstanceCapacitySample rows");
            }
        }
    }

    // 6. Stamp dead-man's-switch key (`OwnCheckRuns.record(OwnCheck.InstanceCapacity)`).
    let _ = deps
        .cache
        .set(
            OWN_CHECK_INSTANCE_CAPACITY_KEY,
            now.to_rfc3339(),
            OWN_CHECK_TTL,
        )
        .await;

    Ok(summary)
}

/// The latest `InstanceHealthLog` entry of `event_type`, `None` when it has none.
pub async fn read_latest_health_log(
    pool: &PgPool,
    event_type: &str,
) -> Result<Option<LatestHealthLog>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "status", "createdAt", "nextCheckAt", "metadata"
           FROM "InstanceHealthLog"
           WHERE "deletedAt" IS NULL
             AND "eventType" = $1
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(event_type)
    .fetch_optional(pool)
    .await?;

    let Some(r) = row else {
        return Ok(None);
    };
    Ok(Some(LatestHealthLog {
        status: r.try_get("status")?,
        created_at: r.try_get("createdAt")?,
        next_check_at: r.try_get("nextCheckAt").ok().flatten(),
        metadata: r
            .try_get::<Option<Value>, _>("metadata")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({})),
    }))
}
