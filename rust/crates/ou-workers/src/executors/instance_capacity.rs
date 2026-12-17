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
//!    - `postgres-connections` (`PostgresConnectionCapacityNotification`)
//!    - `postgres-disk` (`PostgresDiskCapacityNotification`, gated on `POSTGRES_VOLUME_SIZE_BYTES`)
//!    - `clickhouse-disk` (`ClickHouseCapacityNotification`, gated on `GlobalConfig`, with 14-day growth forecast)
//!    - `probe-backlog` (`ProbeBacklogNotification`)
//! 4. Drives the `InstanceHealthLog` hysteresis + 60m retry cooldown + critical
//!    escalation + `toldElsewhere` + resolved recovery state machine, emailing
//!    all active master admins with `InstanceCapacityWarning.hbs` (or
//!    `SimpleMessage.hbs` on recovery).
//! 5. Records hourly `InstanceCapacitySample` rows (55m throttle per `(check, scope)`)
//!    and prunes samples older than 400 days (up to 10 batches of 1000).
//! 6. Stamps the dead-man's-switch key `"own-check-last-run-instance-capacity"` (7d TTL).

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::interfaces::ClientLike;
use ou_cache::AtomicCacheBackend;
use ou_i18n::to_reader_language;
use ou_markdown::escape::safe_html_escape;
use ou_notifications::email_templates::EmailEnvelope;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

/// Distributed lease key (`instance-health-job-lease-oneuptime:instance-health:instance-capacity`).
pub const INSTANCE_CAPACITY_LEASE_KEY: &str =
    "instance-health-job-lease-oneuptime:instance-health:instance-capacity";
/// Lease TTL: 20 minutes (exceeds 15-minute job timeout).
const INSTANCE_CAPACITY_LEASE_TTL: Duration = Duration::from_secs(20 * 60);

/// Dead-man's-switch key matching Node's `OwnCheckRuns.record(OwnCheck.InstanceCapacity)`.
pub const OWN_CHECK_INSTANCE_CAPACITY_KEY: &str = ou_admin::own_work::INSTANCE_CAPACITY_RUN_KEY;
const OWN_CHECK_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const READ_TIMEOUT: Duration = Duration::from_secs(10);
const RETRY_COOLDOWN_MINUTES: i64 = 60;
const SAMPLE_THROTTLE_MINUTES: i64 = 55;
const SAMPLE_RETENTION_DAYS: i64 = 400;
const DELETE_BATCH_SIZE: i64 = 1000;
const DELETE_MAX_BATCHES: usize = 10;
const FORECAST_HISTORY_DAYS: i64 = 14;
const FORECAST_MIN_CHANGES: usize = 3;
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Exact queues scanned by `queue-backlog` (`INSTANCE_CAPACITY_QUEUES`).
const INSTANCE_CAPACITY_QUEUES: [&str; 7] = [
    "Telemetry",
    "MonitorIngest",
    "Worker",
    "WorkerCritical",
    "WorkerNotifications",
    "TelemetryMonitorEvaluation",
    "RecordCreatedFollowUp",
];

const QUEUE_CRITICAL_FIX_MS: f64 = 60.0 * 60.0 * 1000.0; // 60 min
const QUEUE_DEFAULT_NEAR_MS: f64 = 10.0 * 60.0 * 1000.0; // 10 min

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

    fn was_near_limit(&self) -> bool {
        self.is_active() || self.is_retryable_failure() || self.is_pending_delivery()
    }

    /// Whether it was opened without an email, another notification having told the admins.
    pub fn told_elsewhere(&self) -> bool {
        self.metadata
            .get("toldElsewhere")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    fn notified_as_critical(&self) -> Option<bool> {
        self.metadata
            .get("notifiedAsCritical")
            .and_then(Value::as_bool)
    }

    fn incident_started_at(&self) -> Option<DateTime<Utc>> {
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

async fn run_capacity_evaluation_under_lease(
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
    let mut evaluations: Vec<CapacityEvaluation> = Vec::with_capacity(CapacityCheckKind::ALL.len());
    let mut samples: Vec<CapacitySampleReading> = Vec::new();

    let was_near = |k: CapacityCheckKind| -> bool {
        latest_by_event
            .get(k.event_type())
            .and_then(|o| o.as_ref())
            .is_some_and(LatestHealthLog::was_near_limit)
    };

    if !deadline.has_passed() {
        let (ev, mut s) =
            read_valkey_memory_capacity(deps, was_near(CapacityCheckKind::ValkeyMemory)).await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) =
            read_queue_backlog_capacity(deps, now, was_near(CapacityCheckKind::QueueBacklog)).await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) = read_postgres_connections_capacity(
            deps,
            was_near(CapacityCheckKind::PostgresConnections),
        )
        .await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) =
            read_postgres_disk_capacity(deps, was_near(CapacityCheckKind::PostgresDisk)).await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) =
            read_clickhouse_disk_capacity(deps, now, was_near(CapacityCheckKind::ClickHouseDisk))
                .await;
        evaluations.push(ev);
        samples.append(&mut s);
    }
    if !deadline.has_passed() {
        let (ev, mut s) =
            read_probe_backlog_capacity(deps, now, was_near(CapacityCheckKind::ProbeBacklog)).await;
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

// ============================================================================
// Capacity Readers (6 Checks)
// ============================================================================

/// Parses a byte quantity from raw digits or Kubernetes-style suffixes (`25Gi`, `25G`, `500Mi`, `1Ti`).
pub fn parse_byte_quantity(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<u64>() {
        return (n > 0).then_some(n);
    }
    let idx = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num_part = s[..idx].trim();
    let unit_part = s[idx..].trim();
    let val: f64 = num_part.parse().ok()?;
    if !val.is_finite() || val <= 0.0 {
        return None;
    }
    let mult: f64 = match unit_part {
        "" | "B" | "b" => 1.0,
        "Ki" | "KiB" => 1024.0,
        "Mi" | "MiB" => 1024.0 * 1024.0,
        "Gi" | "GiB" => 1024.0 * 1024.0 * 1024.0,
        "Ti" | "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "K" | "k" | "KB" => 1_000.0,
        "M" | "MB" => 1_000_000.0,
        "G" | "GB" => 1_000_000_000.0,
        "T" | "TB" => 1_000_000_000_000.0,
        _ => return None,
    };
    let bytes = (val * mult).round();
    if !bytes.is_finite() || bytes < 1.0 || bytes > (u64::MAX as f64) {
        return None;
    }
    Some(bytes as u64)
}

/// Parses `used_memory` and `maxmemory` from Valkey/Redis `INFO` output.
pub fn parse_valkey_info_memory(info: &str) -> Option<(u64, u64)> {
    let mut used: Option<u64> = None;
    let mut max: Option<u64> = None;
    for line in info.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("used_memory:") {
            used = rest.trim().parse::<u64>().ok();
        } else if let Some(rest) = trimmed.strip_prefix("maxmemory:") {
            max = rest.trim().parse::<u64>().ok();
        }
    }
    Some((used?, max.unwrap_or(0)))
}

fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn format_percent(p: f64) -> String {
    format!("{:.0}%", p.clamp(0.0, 100.0))
}

fn format_duration_ms(ms: f64) -> String {
    let secs = (ms / 1000.0).round().max(0.0) as u64;
    if secs >= 3600 {
        let hrs = secs / 3600;
        let mins = (secs % 3600) / 60;
        if mins == 0 {
            format!("{hrs}h")
        } else {
            format!("{hrs}h {mins}m")
        }
    } else if secs >= 60 {
        let mins = secs / 60;
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}

fn unknown_eval(kind: CapacityCheckKind, is_not_applicable: bool) -> CapacityEvaluation {
    CapacityEvaluation {
        kind,
        is_enabled: true,
        is_not_applicable,
        state: CapacityState::Unknown,
        is_critical: false,
        observed_percent: None,
        threshold_percent: None,
        subject: format!("{} capacity", kind.title()),
        measure: "Unable to read current capacity.".to_string(),
        forecast: None,
        limit_summary: String::new(),
        remediation: kind.default_remediation().to_string(),
        metadata: json!({ "state": "unknown", "isNotApplicable": is_not_applicable }),
    }
}

/// Pure Valkey memory evaluator (`>= 70%` near / `< 60%` healthy / `>= 85%` or refuse percent critical; `max == 0` -> NearLimit warning).
pub fn evaluate_valkey_memory_reading(
    name: &str,
    used_bytes: u64,
    max_bytes: u64,
    refuse_percent: f64,
    was_near_limit: bool,
) -> CapacityEvaluation {
    if max_bytes == 0 {
        return CapacityEvaluation {
            kind: CapacityCheckKind::ValkeyMemory,
            is_enabled: true,
            is_not_applicable: false,
            state: CapacityState::NearLimit,
            is_critical: false,
            observed_percent: None,
            threshold_percent: Some(70),
            subject: format!("ACTION REQUIRED: {name} has no memory limit"),
            measure: format!(
                "{name} is using {} with maxmemory set to 0 (unlimited).",
                format_bytes(used_bytes)
            ),
            forecast: None,
            limit_summary: "Valkey has no configured maxmemory limit and can grow until the host runs out of RAM.".to_string(),
            remediation: CapacityCheckKind::ValkeyMemory.default_remediation().to_string(),
            metadata: json!({
                "state": "near-limit",
                "usedBytes": used_bytes,
                "maxBytes": 0,
                "name": name,
            }),
        };
    }

    let percent = ((used_bytes as f64) / (max_bytes as f64)) * 100.0;
    let is_near = if was_near_limit {
        percent >= 60.0
    } else {
        percent >= 70.0
    };
    let is_critical = percent >= 85.0 || (refuse_percent > 0.0 && percent >= refuse_percent);
    let state = if is_near {
        CapacityState::NearLimit
    } else {
        CapacityState::Healthy
    };
    let pct_str = format_percent(percent);

    CapacityEvaluation {
        kind: CapacityCheckKind::ValkeyMemory,
        is_enabled: true,
        is_not_applicable: false,
        state,
        is_critical: is_near && is_critical,
        observed_percent: Some(percent),
        threshold_percent: Some(70),
        subject: format!("ACTION REQUIRED: {name} is near its memory limit ({pct_str} used)"),
        measure: format!(
            "{name} is using {} of {} ({pct_str}).",
            format_bytes(used_bytes),
            format_bytes(max_bytes)
        ),
        forecast: None,
        limit_summary: format!(
            "Memory warning triggers at 70% and critical at 85% (refuse threshold {:.0}%).",
            refuse_percent
        ),
        remediation: CapacityCheckKind::ValkeyMemory
            .default_remediation()
            .to_string(),
        metadata: json!({
            "state": state,
            "usedBytes": used_bytes,
            "maxBytes": max_bytes,
            "percent": percent,
            "name": name,
        }),
    }
}

async fn read_valkey_memory_capacity(
    deps: &ExecutorDeps,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let Some(ref valkey) = deps.valkey else {
        return (
            unknown_eval(CapacityCheckKind::ValkeyMemory, false),
            Vec::new(),
        );
    };
    let refuse_percent = deps
        .env
        .get_non_empty("TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(85.0);

    let info_res: Result<Result<String, _>, _> =
        tokio::time::timeout(READ_TIMEOUT, valkey.client().info::<String>(None)).await;
    let Ok(Ok(info_str)) = info_res else {
        return (
            unknown_eval(CapacityCheckKind::ValkeyMemory, false),
            Vec::new(),
        );
    };
    let Some((used_bytes, max_bytes)) = parse_valkey_info_memory(&info_str) else {
        return (
            unknown_eval(CapacityCheckKind::ValkeyMemory, false),
            Vec::new(),
        );
    };

    let sample = CapacitySampleReading {
        check: CapacityCheckKind::ValkeyMemory.check_slug(),
        scope: "valkey".to_string(),
        value: used_bytes as f64,
        limit: (max_bytes > 0).then_some(max_bytes as f64),
    };
    let eval = evaluate_valkey_memory_reading(
        "Valkey",
        used_bytes,
        max_bytes,
        refuse_percent,
        was_near_limit,
    );
    (eval, vec![sample])
}

fn queue_thresholds_ms(queue: &str) -> (f64, f64) {
    match queue {
        "WorkerCritical"
        | "MonitorIngest"
        | "TelemetryMonitorEvaluation"
        | "RecordCreatedFollowUp" => (120_000.0, 30_000.0), // 2m / 30s
        "WorkerNotifications" => (300_000.0, 60_000.0), // 5m / 1m
        _ => (QUEUE_DEFAULT_NEAR_MS, 120_000.0),        // 10m / 2m
    }
}

async fn read_queue_backlog_capacity(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let queues_vec: Vec<String> = INSTANCE_CAPACITY_QUEUES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let query_fut = sqlx::query(
        r#"SELECT "queue",
                  GREATEST(0.0, EXTRACT(EPOCH FROM ($1 - MIN("available_at")))::float8 * 1000.0) AS oldest_ms
           FROM "ou_jobs"
           WHERE "status" = 'queued'
             AND "available_at" <= $1
             AND "queue" = ANY($2::text[])
           GROUP BY "queue""#,
    )
    .bind(now)
    .bind(&queues_vec)
    .fetch_all(&deps.pool);

    let Ok(Ok(rows)) = tokio::time::timeout(READ_TIMEOUT, query_fut).await else {
        return (
            unknown_eval(CapacityCheckKind::QueueBacklog, false),
            Vec::new(),
        );
    };

    let mut wait_by_queue: HashMap<String, f64> = HashMap::new();
    for row in rows {
        if let (Ok(q), Ok(ms)) = (
            row.try_get::<String, _>("queue"),
            row.try_get::<f64, _>("oldest_ms"),
        ) {
            wait_by_queue.insert(q, ms.max(0.0));
        }
    }

    let mut samples = Vec::with_capacity(INSTANCE_CAPACITY_QUEUES.len());
    let mut worst_near: Option<(&'static str, f64, f64, bool)> = None;
    let mut longest: (&'static str, f64, f64) =
        (INSTANCE_CAPACITY_QUEUES[0], 0.0, QUEUE_DEFAULT_NEAR_MS);

    for queue in INSTANCE_CAPACITY_QUEUES {
        let wait_ms = wait_by_queue.get(queue).copied().unwrap_or(0.0);
        let (near_ms, healthy_below_ms) = queue_thresholds_ms(queue);
        samples.push(CapacitySampleReading {
            check: CapacityCheckKind::QueueBacklog.check_slug(),
            scope: queue.to_string(),
            value: wait_ms,
            limit: Some(QUEUE_DEFAULT_NEAR_MS),
        });

        if wait_ms > longest.1 {
            longest = (queue, wait_ms, near_ms);
        }
        let is_near = if was_near_limit {
            wait_ms >= healthy_below_ms
        } else {
            wait_ms >= near_ms
        };
        if is_near {
            let is_crit = wait_ms >= QUEUE_CRITICAL_FIX_MS;
            let ratio = wait_ms / near_ms;
            let replace = match worst_near {
                None => true,
                Some((_, prev_wait, prev_near, prev_crit)) => {
                    (is_crit && !prev_crit)
                        || (is_crit == prev_crit && ratio > prev_wait / prev_near)
                }
            };
            if replace {
                worst_near = Some((queue, wait_ms, near_ms, is_crit));
            }
        }
    }

    let eval = if let Some((queue, wait_ms, near_ms, is_critical)) = worst_near {
        let dur_str = format_duration_ms(wait_ms);
        let pct = ((wait_ms / near_ms) * 100.0).min(999.0);
        CapacityEvaluation {
            kind: CapacityCheckKind::QueueBacklog,
            is_enabled: true,
            is_not_applicable: false,
            state: CapacityState::NearLimit,
            is_critical,
            observed_percent: Some(pct),
            threshold_percent: Some(100),
            subject: format!(
                "ACTION REQUIRED: Background jobs are falling behind (the {queue} queue's oldest job has waited {dur_str})"
            ),
            measure: format!(
                "The oldest waiting job on queue {queue} has waited {dur_str}."
            ),
            forecast: None,
            limit_summary: format!(
                "Warning threshold for {queue} is {} (critical at 1h).",
                format_duration_ms(near_ms)
            ),
            remediation: CapacityCheckKind::QueueBacklog
                .default_remediation()
                .to_string(),
            metadata: json!({
                "state": "near-limit",
                "queue": queue,
                "oldestWaitingMs": wait_ms,
                "nearLimitMs": near_ms,
            }),
        }
    } else {
        CapacityEvaluation {
            kind: CapacityCheckKind::QueueBacklog,
            is_enabled: true,
            is_not_applicable: false,
            state: CapacityState::Healthy,
            is_critical: false,
            observed_percent: Some(((longest.1 / longest.2) * 100.0).min(100.0)),
            threshold_percent: Some(100),
            subject: "Background jobs capacity".to_string(),
            measure: format!(
                "Longest ready job wait is {} on {}.",
                format_duration_ms(longest.1),
                longest.0
            ),
            forecast: None,
            limit_summary: "All monitored queues are draining within thresholds.".to_string(),
            remediation: CapacityCheckKind::QueueBacklog
                .default_remediation()
                .to_string(),
            metadata: json!({
                "state": "healthy",
                "queue": longest.0,
                "oldestWaitingMs": longest.1,
            }),
        }
    };

    (eval, samples)
}

async fn read_postgres_connections_capacity(
    deps: &ExecutorDeps,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let query_fut = sqlx::query(
        r#"SELECT
              (SELECT setting::int FROM pg_settings WHERE name = 'max_connections') AS max_connections,
              COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'superuser_reserved_connections'), 0)
                + COALESCE((SELECT setting::int FROM pg_settings WHERE name = 'reserved_connections'), 0)
                AS reserved_connections,
              (SELECT COALESCE(sum(numbackends), 0) FROM pg_stat_database)::bigint AS backends"#,
    )
    .fetch_one(&deps.pool);

    let Ok(Ok(row)) = tokio::time::timeout(READ_TIMEOUT, query_fut).await else {
        return (
            unknown_eval(CapacityCheckKind::PostgresConnections, false),
            Vec::new(),
        );
    };

    let max_conn: i32 = row.try_get("max_connections").unwrap_or(0);
    let reserved: i32 = row.try_get("reserved_connections").unwrap_or(0);
    let backends: i64 = row.try_get("backends").unwrap_or(0);
    if max_conn <= 0 {
        return (
            unknown_eval(CapacityCheckKind::PostgresConnections, false),
            Vec::new(),
        );
    }

    let usable = i64::from((max_conn - reserved).max(1));
    let percent = ((backends.max(0) as f64) / (usable as f64)) * 100.0;
    let is_near = if was_near_limit {
        percent >= 70.0
    } else {
        percent >= 80.0
    };
    let is_critical = percent >= 90.0;
    let state = if is_near {
        CapacityState::NearLimit
    } else {
        CapacityState::Healthy
    };
    let pct_str = format_percent(percent);

    let sample = CapacitySampleReading {
        check: CapacityCheckKind::PostgresConnections.check_slug(),
        scope: "postgres".to_string(),
        value: backends.max(0) as f64,
        limit: Some(usable as f64),
    };

    let eval = CapacityEvaluation {
        kind: CapacityCheckKind::PostgresConnections,
        is_enabled: true,
        is_not_applicable: false,
        state,
        is_critical: is_near && is_critical,
        observed_percent: Some(percent),
        threshold_percent: Some(80),
        subject: format!(
            "ACTION REQUIRED: PostgreSQL is near its connection limit ({pct_str} in use)"
        ),
        measure: format!(
            "{backends} of {usable} usable PostgreSQL connections are in use ({pct_str})."
        ),
        forecast: None,
        limit_summary: format!(
            "max_connections is {max_conn} ({reserved} reserved); warning at 80%, critical at 90%."
        ),
        remediation: CapacityCheckKind::PostgresConnections
            .default_remediation()
            .to_string(),
        metadata: json!({
            "state": state,
            "backends": backends,
            "usableConnections": usable,
            "maxConnections": max_conn,
            "percent": percent,
        }),
    };

    (eval, vec![sample])
}

async fn read_postgres_disk_capacity(
    deps: &ExecutorDeps,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let Some(total_bytes) = deps
        .env
        .get_non_empty("POSTGRES_VOLUME_SIZE_BYTES")
        .and_then(|raw| parse_byte_quantity(&raw))
    else {
        return (
            unknown_eval(CapacityCheckKind::PostgresDisk, true),
            Vec::new(),
        );
    };

    let db_size_fut = sqlx::query_scalar::<_, i64>(
        r#"SELECT COALESCE(sum(pg_database_size(oid)), 0)::bigint
           FROM pg_database
           WHERE has_database_privilege(oid, 'CONNECT')"#,
    )
    .fetch_one(&deps.pool);
    let Ok(Ok(db_bytes_i64)) = tokio::time::timeout(READ_TIMEOUT, db_size_fut).await else {
        return (
            unknown_eval(CapacityCheckKind::PostgresDisk, false),
            Vec::new(),
        );
    };

    // WAL size is best-effort (non-superuser roles may lack permission to pg_ls_waldir).
    let wal_fut = sqlx::query_scalar::<_, i64>(
        r#"SELECT COALESCE(sum(size), 0)::bigint FROM pg_ls_waldir()"#,
    )
    .fetch_one(&deps.pool);
    let wal_bytes_u64 = match tokio::time::timeout(READ_TIMEOUT, wal_fut).await {
        Ok(Ok(n)) if n > 0 => n as u64,
        _ => 0u64,
    };

    let used_bytes = (db_bytes_i64.max(0) as u64)
        .saturating_add(wal_bytes_u64)
        .min(total_bytes);
    let percent = ((used_bytes as f64) / (total_bytes as f64)) * 100.0;
    let is_near = if was_near_limit {
        percent >= 75.0
    } else {
        percent >= 80.0
    };
    let is_critical = percent >= 90.0;
    let state = if is_near {
        CapacityState::NearLimit
    } else {
        CapacityState::Healthy
    };
    let pct_str = format_percent(percent);

    let subject = if is_critical {
        format!("ACTION REQUIRED: PostgreSQL's disk is almost full ({pct_str} used)")
    } else {
        format!("ACTION REQUIRED: PostgreSQL's disk is near its limit ({pct_str} used)")
    };

    let sample = CapacitySampleReading {
        check: CapacityCheckKind::PostgresDisk.check_slug(),
        scope: "postgres-volume".to_string(),
        value: used_bytes as f64,
        limit: Some(total_bytes as f64),
    };

    let eval = CapacityEvaluation {
        kind: CapacityCheckKind::PostgresDisk,
        is_enabled: true,
        is_not_applicable: false,
        state,
        is_critical: is_near && is_critical,
        observed_percent: Some(percent),
        threshold_percent: Some(80),
        subject,
        measure: format!(
            "PostgreSQL is using {} of {} ({pct_str}).",
            format_bytes(used_bytes),
            format_bytes(total_bytes)
        ),
        forecast: None,
        limit_summary: "Warning triggers at 80% disk usage and critical at 90%.".to_string(),
        remediation: CapacityCheckKind::PostgresDisk
            .default_remediation()
            .to_string(),
        metadata: json!({
            "state": state,
            "usedBytes": used_bytes,
            "totalBytes": total_bytes,
            "percent": percent,
        }),
    };

    (eval, vec![sample])
}

#[derive(Debug, Deserialize)]
struct ClickHouseDiskRow {
    host: String,
    disk_name: String,
    free_space: u64,
    total_space: u64,
}

/// Computes median daily change and estimated days until full from recent `(sampled_at, value)` points.
pub fn forecast_days_until_full(
    points: &[(DateTime<Utc>, f64)],
    current_value: f64,
    capacity: f64,
) -> Option<f64> {
    if capacity <= 0.0 {
        return None;
    }
    if current_value >= capacity {
        return Some(0.0);
    }
    let mut by_day: BTreeMap<chrono::NaiveDate, (DateTime<Utc>, f64)> = BTreeMap::new();
    for &(ts, val) in points {
        let day = ts.date_naive();
        match by_day.get(&day) {
            Some(&(prev_ts, _)) if prev_ts > ts => {}
            _ => {
                by_day.insert(day, (ts, val));
            }
        }
    }
    let daily: Vec<(chrono::NaiveDate, f64)> = by_day
        .into_iter()
        .map(|(day, (_, val))| (day, val))
        .collect();
    if daily.len() < FORECAST_MIN_CHANGES + 1 {
        return None;
    }
    let mut changes: Vec<f64> = Vec::new();
    for win in daily.windows(2) {
        let days_diff = (win[1].0 - win[0].0).num_days();
        if days_diff > 0 {
            changes.push((win[1].1 - win[0].1) / (days_diff as f64));
        }
    }
    if changes.len() < FORECAST_MIN_CHANGES {
        return None;
    }
    changes.sort_by(|a, b| a.total_cmp(b));
    let mid = changes.len() / 2;
    let median = if changes.len() % 2 == 1 {
        changes[mid]
    } else {
        (changes[mid - 1] + changes[mid]) / 2.0
    };
    if median <= 0.0 {
        return None;
    }
    let days = (capacity - current_value) / median;
    if !days.is_finite() || days > 365.0 {
        return None;
    }
    Some(days.max(0.0))
}

async fn read_clickhouse_disk_capacity(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    // 1. Read GlobalConfig ClickHouse notification settings.
    let cfg_row: Option<(Option<bool>, Option<i32>)> = sqlx::query_as(
        r#"SELECT "clickhouseCapacityNotificationEnabled",
                  "clickhouseCapacityNotificationThresholdPercent"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(&deps.pool)
    .await
    .ok()
    .flatten();

    let (is_enabled, near_threshold_i32) = match cfg_row {
        Some((enabled, thresh)) => (enabled.unwrap_or(true), thresh.unwrap_or(80).clamp(1, 100)),
        None => (true, 80),
    };
    if !is_enabled {
        let mut ev = unknown_eval(CapacityCheckKind::ClickHouseDisk, false);
        ev.is_enabled = false;
        return (ev, Vec::new());
    }

    let Some(ref ch) = deps.clickhouse else {
        return (
            unknown_eval(CapacityCheckKind::ClickHouseDisk, false),
            Vec::new(),
        );
    };

    let sql = "SELECT hostName() AS host, name AS disk_name, free_space, total_space \
               FROM system.disks \
               WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
               ORDER BY host ASC, disk_name ASC";

    let Ok(Ok(disks)) = tokio::time::timeout(
        READ_TIMEOUT,
        ch.query_readonly_json_rows::<ClickHouseDiskRow>(sql, 10),
    )
    .await
    else {
        return (
            unknown_eval(CapacityCheckKind::ClickHouseDisk, false),
            Vec::new(),
        );
    };
    if disks.is_empty() {
        return (
            unknown_eval(CapacityCheckKind::ClickHouseDisk, false),
            Vec::new(),
        );
    }

    // Load 14-day sample history for fallback growth forecast (bounded so an anomalous
    // sample backlog cannot pull an unbounded result set).
    let history_rows: Vec<(String, f64, DateTime<Utc>)> = match sqlx::query_as(
        r#"SELECT "scope", "value"::float8, "sampledAt"
           FROM "InstanceCapacitySample"
           WHERE "deletedAt" IS NULL
             AND "check" = 'clickhouse-disk'
             AND "sampledAt" >= $1
           ORDER BY "sampledAt" DESC
           LIMIT 5000"#,
    )
    .bind(now - ChronoDuration::days(FORECAST_HISTORY_DAYS))
    .fetch_all(&deps.pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "Failed to load ClickHouse disk sample history for growth forecast"
            );
            Vec::new()
        }
    };

    let mut history_by_scope: HashMap<String, Vec<(DateTime<Utc>, f64)>> = HashMap::new();
    for (scope, val, ts) in history_rows {
        history_by_scope.entry(scope).or_default().push((ts, val));
    }

    let near_pct = f64::from(near_threshold_i32);
    let healthy_below = f64::from((near_threshold_i32 - 5).max(1));
    let critical_pct = f64::from(near_threshold_i32.max(90));

    let mut samples = Vec::with_capacity(disks.len());
    let mut best_choice: Option<(u8, f64, CapacityEvaluation)> = None;

    for disk in disks {
        let used_bytes = disk
            .total_space
            .saturating_sub(disk.free_space)
            .min(disk.total_space);
        let percent = ((used_bytes as f64) / (disk.total_space as f64)) * 100.0;
        let scope = [disk.host.trim(), disk.disk_name.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !scope.is_empty() && scope.len() <= 500 {
            samples.push(CapacitySampleReading {
                check: CapacityCheckKind::ClickHouseDisk.check_slug(),
                scope: scope.clone(),
                value: used_bytes as f64,
                limit: Some(disk.total_space as f64),
            });
        }

        let days_left = history_by_scope.get(&scope).and_then(|pts| {
            forecast_days_until_full(pts, used_bytes as f64, disk.total_space as f64)
        });

        let pct_near = if was_near_limit {
            percent >= healthy_below
        } else {
            percent >= near_pct
        };
        let forecast_near =
            days_left.is_some_and(|d| if was_near_limit { d < 21.0 } else { d < 14.0 });
        let is_near = pct_near || forecast_near;
        let is_critical = percent >= critical_pct || days_left.is_some_and(|d| d < 3.0);
        let level: u8 = if is_near && is_critical {
            2
        } else if is_near {
            1
        } else {
            0
        };

        let pct_str = format_percent(percent);
        let forecast_text = days_left.map(|d| {
            let rounded = d.round().max(0.0) as u64;
            if rounded == 0 {
                "Estimated to fill in less than 1 day at current growth.".to_string()
            } else if rounded == 1 {
                "Estimated to fill in about 1 day at current growth.".to_string()
            } else {
                format!("Estimated to fill in about {rounded} days at current growth.")
            }
        });

        let subject = if forecast_near && percent < critical_pct {
            let days_str = match days_left.map(|d| d.round().max(1.0) as u64) {
                Some(1) => "1 day".to_string(),
                Some(d) => format!("{d} days"),
                None => "under 14 days".to_string(),
            };
            format!("ACTION REQUIRED: ClickHouse's disk fills in about {days_str} ({pct_str} used)")
        } else if is_critical {
            format!("ACTION REQUIRED: ClickHouse's disk is almost full ({pct_str} used)")
        } else {
            format!("ACTION REQUIRED: ClickHouse's disk is near its limit ({pct_str} used)")
        };

        let ev = CapacityEvaluation {
            kind: CapacityCheckKind::ClickHouseDisk,
            is_enabled: true,
            is_not_applicable: false,
            state: if is_near {
                CapacityState::NearLimit
            } else {
                CapacityState::Healthy
            },
            is_critical: is_near && is_critical,
            observed_percent: Some(percent),
            threshold_percent: Some(near_threshold_i32),
            subject,
            measure: format!(
                "ClickHouse disk {} is using {} of {} ({pct_str}).",
                scope,
                format_bytes(used_bytes),
                format_bytes(disk.total_space)
            ),
            forecast: forecast_text,
            limit_summary: format!(
                "Warning triggers at {near_threshold_i32}% (or <14 days forecast); critical at {:.0}% (or <3 days).",
                critical_pct
            ),
            remediation: CapacityCheckKind::ClickHouseDisk
                .default_remediation()
                .to_string(),
            metadata: json!({
                "state": if is_near { "near-limit" } else { "healthy" },
                "scope": scope,
                "usedBytes": used_bytes,
                "totalBytes": disk.total_space,
                "percent": percent,
                "daysUntilFull": days_left,
            }),
        };

        let replace = match best_choice {
            None => true,
            Some((prev_lvl, prev_pct, _)) => {
                level > prev_lvl || (level == prev_lvl && percent > prev_pct)
            }
        };
        if replace {
            best_choice = Some((level, percent, ev));
        }
    }

    match best_choice {
        Some((_, _, ev)) => (ev, samples),
        None => (
            unknown_eval(CapacityCheckKind::ClickHouseDisk, false),
            samples,
        ),
    }
}

async fn read_probe_backlog_capacity(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    was_near_limit: bool,
) -> (CapacityEvaluation, Vec<CapacitySampleReading>) {
    let probes_fut = sqlx::query(
        r#"SELECT "_id", "name", "connectionStatus"
           FROM "Probe"
           WHERE "deletedAt" IS NULL AND "isGlobalProbe" = TRUE"#,
    )
    .fetch_all(&deps.pool);

    let Ok(Ok(probe_rows)) = tokio::time::timeout(READ_TIMEOUT, probes_fut).await else {
        return (
            unknown_eval(CapacityCheckKind::ProbeBacklog, false),
            Vec::new(),
        );
    };

    if probe_rows.is_empty() {
        return (
            unknown_eval(CapacityCheckKind::ProbeBacklog, true),
            Vec::new(),
        );
    }

    let mut connected_ids: Vec<Uuid> = Vec::new();
    let mut names_by_id: HashMap<Uuid, String> = HashMap::new();
    for row in probe_rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let status: Option<String> = row.try_get("connectionStatus").ok().flatten();
        if status.as_deref() == Some("connected") {
            let name: String = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_else(|| id.to_string());
            connected_ids.push(id);
            names_by_id.insert(id, name);
        }
    }

    if connected_ids.is_empty() {
        // Global probes exist but none are connected -> hold state (Unknown, not applicable = false).
        return (
            unknown_eval(CapacityCheckKind::ProbeBacklog, false),
            Vec::new(),
        );
    }

    let late_before = now - ChronoDuration::minutes(5);
    let active_subs: Vec<String> = vec![
        "active".to_string(),
        "trialing".to_string(),
        "past_due".to_string(),
    ];

    let counts_fut = sqlx::query(
        r#"SELECT pr."probeId" AS "probeId", c."monitors", c."late"
           FROM unnest($1::uuid[]) AS pr("probeId")
           CROSS JOIN LATERAL (
             SELECT COUNT(*)::int AS "monitors",
                    (COUNT(*) FILTER (WHERE mp."nextPingAt" <= $2))::int AS "late"
             FROM "MonitorProbe" mp
             INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
             INNER JOIN "Project" p ON mp."projectId" = p."_id"
             WHERE mp."probeId" = pr."probeId"
               AND mp."isEnabled" = TRUE
               AND mp."deletedAt" IS NULL
               AND COALESCE(m."isArchived", FALSE) = FALSE
               AND COALESCE(m."disableActiveMonitoring", FALSE) = FALSE
               AND COALESCE(m."disableActiveMonitoringBecauseOfManualIncident", FALSE) = FALSE
               AND COALESCE(m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE) = FALSE
               AND m."deletedAt" IS NULL
               AND p."deletedAt" IS NULL
               AND COALESCE(p."isBlocked", FALSE) = FALSE
               AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($3::text[]))
               AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($3::text[]))
           ) AS c"#,
    )
    .bind(&connected_ids)
    .bind(late_before)
    .bind(&active_subs)
    .fetch_all(&deps.pool);

    let Ok(Ok(count_rows)) = tokio::time::timeout(READ_TIMEOUT, counts_fut).await else {
        return (
            unknown_eval(CapacityCheckKind::ProbeBacklog, false),
            Vec::new(),
        );
    };

    let mut samples = Vec::new();
    let mut total_monitors: i64 = 0;
    let mut worst: Option<(Uuid, String, i32, i32, f64, bool)> = None;

    for row in count_rows {
        let Ok(pid) = row.try_get::<Uuid, _>("probeId") else {
            continue;
        };
        let monitors: i32 = row.try_get("monitors").unwrap_or(0);
        let late: i32 = row.try_get("late").unwrap_or(0);
        total_monitors += i64::from(monitors.max(0));

        if monitors > 0 {
            let ten_pct = ((f64::from(monitors) * 0.10).ceil() as i32).max(10);
            samples.push(CapacitySampleReading {
                check: CapacityCheckKind::ProbeBacklog.check_slug(),
                scope: pid.to_string(),
                value: f64::from(late.min(monitors).max(0)),
                limit: Some(f64::from(ten_pct)),
            });

            let pct = (f64::from(late.max(0)) / f64::from(monitors)) * 100.0;
            let is_near = if was_near_limit {
                pct >= 2.0
            } else {
                pct >= 10.0 && late >= 10
            };
            let name = names_by_id
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| pid.to_string());
            let replace = match worst {
                None => true,
                Some((_, _, _, _, prev_pct, prev_near)) => {
                    (is_near && !prev_near) || (is_near == prev_near && pct > prev_pct)
                }
            };
            if replace {
                worst = Some((pid, name, monitors, late, pct, is_near));
            }
        }
    }

    if total_monitors == 0 {
        return (
            CapacityEvaluation {
                kind: CapacityCheckKind::ProbeBacklog,
                is_enabled: true,
                is_not_applicable: false,
                state: CapacityState::Healthy,
                is_critical: false,
                observed_percent: Some(0.0),
                threshold_percent: Some(10),
                subject: "Global probes capacity".to_string(),
                measure: "No global probe has a monitor to check yet.".to_string(),
                forecast: None,
                limit_summary:
                    "Warning triggers when at least 10% and 10 monitors are >5 minutes late."
                        .to_string(),
                remediation: CapacityCheckKind::ProbeBacklog
                    .default_remediation()
                    .to_string(),
                metadata: json!({ "state": "healthy", "connectedProbes": connected_ids.len(), "monitors": 0 }),
            },
            samples,
        );
    }

    let eval = if let Some((pid, name, monitors, late, pct, is_near)) = worst {
        let pct_str = format_percent(pct);
        CapacityEvaluation {
            kind: CapacityCheckKind::ProbeBacklog,
            is_enabled: true,
            is_not_applicable: false,
            state: if is_near {
                CapacityState::NearLimit
            } else {
                CapacityState::Healthy
            },
            is_critical: false, // Probe backlog never escalates to critical.
            observed_percent: Some(pct),
            threshold_percent: Some(10),
            subject: format!(
                "ACTION REQUIRED: Global probe {name} is falling behind its monitors ({pct_str} late)"
            ),
            measure: format!(
                "Global probe {name} has {late} of {monitors} monitors late by more than 5 minutes ({pct_str})."
            ),
            forecast: None,
            limit_summary: "Warning triggers at >= 10% late (min 10 monitors) and clears below 2%.".to_string(),
            remediation: CapacityCheckKind::ProbeBacklog
                .default_remediation()
                .to_string(),
            metadata: json!({
                "state": if is_near { "near-limit" } else { "healthy" },
                "probeId": pid.to_string(),
                "probeName": name,
                "monitors": monitors,
                "late": late,
                "percent": pct,
            }),
        }
    } else {
        unknown_eval(CapacityCheckKind::ProbeBacklog, false)
    };

    (eval, samples)
}

// ============================================================================
// Notification State Machine + Master Admin Emails
// ============================================================================

async fn apply_health_notification_state_machine(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    eval: &CapacityEvaluation,
    latest: Option<&LatestHealthLog>,
    told_elsewhere: bool,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let is_active = latest.is_some_and(LatestHealthLog::is_active);
    let is_retryable = latest.is_some_and(LatestHealthLog::is_retryable_failure);
    let is_pending = latest.is_some_and(LatestHealthLog::is_pending_delivery);
    let is_open = is_active || is_retryable || is_pending;

    // 1. Check disabled (ClickHouse notifications turned off).
    if !eval.is_enabled {
        if is_open {
            insert_health_log(
                &deps.pool,
                eval.kind.event_type(),
                "Resolved",
                "This instance-health notification state was resolved because the notification was disabled.",
                Some(now),
                None,
                None,
                None,
                eval.threshold_percent,
                json!({ "resolutionReason": "NotificationsDisabled" }),
            )
            .await?;
            return Ok(true);
        }
        return Ok(false);
    }

    // 2. Datastore unreachable (Unknown & applicable) -> hold state.
    if eval.state == CapacityState::Unknown && !eval.is_not_applicable {
        return Ok(false);
    }

    let is_breaching = eval.state == CapacityState::NearLimit;

    // 3. Cooldown active on retry/pending while still breaching.
    if (is_retryable || is_pending)
        && is_breaching
        && latest
            .and_then(|l| l.next_check_at)
            .is_some_and(|t| t > now)
    {
        return Ok(false);
    }

    // 4. Breaching & told elsewhere -> record NotificationActive without emailing.
    if is_breaching && !is_active && told_elsewhere {
        insert_health_log(
            &deps.pool,
            eval.kind.event_type(),
            "NotificationActive",
            &format!(
                "{} capacity notification deduplicated (already active on partner stream).",
                eval.kind.title()
            ),
            None,
            None,
            eval.observed_percent,
            None,
            eval.threshold_percent,
            json!({
                "toldElsewhere": true,
                "notifiedAsCritical": eval.is_critical,
                "incidentStartedAt": now.to_rfc3339(),
                "capacityCheck": eval.metadata,
            }),
        )
        .await?;
        return Ok(true);
    }

    // 5. Breaching & new OR critical escalation (only when previously explicitly notifiedAsCritical == Some(false)).
    let is_escalation = is_active
        && is_breaching
        && eval.is_critical
        && latest.and_then(LatestHealthLog::notified_as_critical) == Some(false);

    if is_breaching && (!is_active || is_escalation) {
        let incident_started_at = latest
            .and_then(LatestHealthLog::incident_started_at)
            .unwrap_or(now);
        let next_retry = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
        let pending_msg = if eval.is_critical {
            format!(
                "Sending critical capacity warning email for {}...",
                eval.kind.title()
            )
        } else {
            format!(
                "Sending capacity warning email for {}...",
                eval.kind.title()
            )
        };
        let mut meta = json!({
            "capacityCheck": eval.metadata,
            "notifiedAsCritical": eval.is_critical,
            "incidentStartedAt": incident_started_at.to_rfc3339(),
        });

        // Step 5a: Durable pending row BEFORE sending email.
        let log_id = insert_health_log(
            &deps.pool,
            eval.kind.event_type(),
            "Running",
            &pending_msg,
            None,
            Some(next_retry),
            eval.observed_percent,
            None,
            eval.threshold_percent,
            meta.clone(),
        )
        .await?;

        // Step 5b: Send InstanceCapacityWarning.hbs to every active master admin.
        let (attempted, succeeded, failed_cnt) =
            send_capacity_warning_to_master_admins(deps, dispatcher, eval).await;

        if let Some(obj) = meta.as_object_mut() {
            obj.insert(
                "notificationDelivery".to_string(),
                json!({ "attempted": attempted, "succeeded": succeeded, "failed": failed_cnt }),
            );
        }

        // Step 5c: Finalize row — if ANY email succeeded, mark NotificationActive (never Failed!).
        if succeeded > 0 {
            let msg = format!(
                "{} Sent warning email to {succeeded}/{attempted} master admin(s).",
                eval.measure
            );
            sqlx::query(
                r#"UPDATE "InstanceHealthLog"
                   SET "status" = 'NotificationActive',
                       "message" = $2,
                       "completedAt" = NULL,
                       "nextCheckAt" = NULL,
                       "metadata" = $3,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(log_id)
            .bind(msg)
            .bind(&meta)
            .execute(&deps.pool)
            .await?;
        } else {
            let msg = if attempted == 0 {
                format!(
                    "{} No eligible master admins found to notify.",
                    eval.measure
                )
            } else {
                format!(
                    "{} Failed to deliver capacity warning email ({failed_cnt}/{attempted} failed).",
                    eval.measure
                )
            };
            sqlx::query(
                r#"UPDATE "InstanceHealthLog"
                   SET "status" = 'Failed',
                       "message" = $2,
                       "completedAt" = $3,
                       "nextCheckAt" = $4,
                       "metadata" = $5,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(log_id)
            .bind(msg)
            .bind(now)
            .bind(next_retry)
            .bind(&meta)
            .execute(&deps.pool)
            .await?;
        }
        return Ok(true);
    }

    // 6. Cleared (Healthy or not applicable) while open -> Resolved + recovery email if NotificationActive & !toldElsewhere.
    if !is_breaching && is_open {
        let reason = if eval.is_not_applicable {
            "NotApplicable"
        } else {
            "ConditionCleared"
        };
        let mut meta = json!({
            "capacityCheck": eval.metadata,
            "resolutionReason": reason,
        });
        let resolved_msg = if eval.is_not_applicable {
            format!(
                "{} capacity notification no longer applies.",
                eval.kind.title()
            )
        } else {
            format!("{} is healthy again. {}", eval.kind.title(), eval.measure)
        };
        let resolved_id = insert_health_log(
            &deps.pool,
            eval.kind.event_type(),
            "Resolved",
            &resolved_msg,
            Some(now),
            None,
            None,
            eval.observed_percent,
            eval.threshold_percent,
            meta.clone(),
        )
        .await?;

        let should_send_resolved = is_active && latest.is_some_and(|l| !l.told_elsewhere());
        if should_send_resolved {
            let started_at = latest
                .and_then(|l| l.incident_started_at().or(Some(l.created_at)))
                .unwrap_or(now);
            let lasted_ms = (now - started_at).num_milliseconds().max(0) as f64;
            let (attempted, succeeded, failed_cnt) =
                send_capacity_resolved_to_master_admins(deps, dispatcher, eval, lasted_ms).await;
            if let Some(obj) = meta.as_object_mut() {
                obj.insert(
                    "resolvedEmailDelivery".to_string(),
                    json!({ "attempted": attempted, "succeeded": succeeded, "failed": failed_cnt }),
                );
                obj.insert("resolvedEmailDelivered".to_string(), json!(succeeded > 0));
            }
            if let Err(err) = sqlx::query(
                r#"UPDATE "InstanceHealthLog"
                   SET "metadata" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(resolved_id)
            .bind(&meta)
            .execute(&deps.pool)
            .await
            {
                tracing::warn!(
                    log_id = %resolved_id,
                    error = %err,
                    "Failed to persist resolvedEmailDelivery metadata on InstanceHealthLog"
                );
            }
        }
        return Ok(true);
    }

    Ok(false)
}

/// Writes one `InstanceHealthLog` entry and answers its id.
#[allow(clippy::too_many_arguments)]
pub async fn insert_health_log(
    pool: &PgPool,
    event_type: &str,
    status: &str,
    message: &str,
    completed_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
    capacity_before: Option<f64>,
    capacity_after: Option<f64>,
    threshold_percent: Option<i32>,
    metadata: Value,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog"
           ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message",
            "completedAt", "nextCheckAt",
            "capacityBeforePercent", "capacityAfterPercent", "thresholdPercent", "metadata")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4,
                   $5, $6,
                   $7::float8::numeric, $8::float8::numeric, $9, $10)"#,
    )
    .bind(id)
    .bind(event_type)
    .bind(status)
    .bind(message)
    .bind(completed_at)
    .bind(next_check_at)
    .bind(capacity_before)
    .bind(capacity_after)
    .bind(threshold_percent)
    .bind(metadata)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The master admins an instance health notification is emailed to - not
/// disabled, not blocked, with an email - as `(id, email, reader language)`;
/// none when they cannot be read.
pub async fn load_master_admins(pool: &PgPool) -> Vec<(Uuid, String, String)> {
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = match sqlx::query_as(
        r#"SELECT "_id", "email", "language"
           FROM "User"
           WHERE "deletedAt" IS NULL
             AND "isMasterAdmin" = TRUE
             AND COALESCE("isDisabled", FALSE) = FALSE
             AND COALESCE("isBlocked", FALSE) = FALSE
             AND "email" IS NOT NULL
           ORDER BY "_id" ASC
           LIMIT 500"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                error = %err,
                "Failed to load master admin users for instance capacity notification"
            );
            Vec::new()
        }
    };

    rows.into_iter()
        .filter_map(|(id, email, lang)| {
            let clean = email?.trim().to_string();
            if clean.is_empty() {
                return None;
            }
            let reader_lang = to_reader_language(lang.as_deref()).to_string();
            Some((id, clean, reader_lang))
        })
        .collect()
}

async fn send_capacity_warning_to_master_admins(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    eval: &CapacityEvaluation,
) -> (u64, u64, u64) {
    let admins = load_master_admins(&deps.pool).await;
    if admins.is_empty() {
        return (0, 0, 0);
    }

    let host = deps.env.get_non_empty("HOST").unwrap_or_default();
    let base_url = if host.is_empty() {
        String::new()
    } else {
        deps.public_base_url().trim_end_matches('/').to_string()
    };
    let health_link = if base_url.is_empty() {
        String::new()
    } else {
        format!("{base_url}/admin/health/capacity")
    };
    let subject = if host.is_empty() {
        eval.subject.clone()
    } else {
        format!("{} on {host}", eval.subject)
    };

    let mut details: Vec<(&str, String)> = vec![
        ("What is running out:", eval.kind.title().to_string()),
        ("How close it is:", eval.measure.clone()),
    ];
    if let Some(ref fc) = eval.forecast {
        details.push(("When it runs out:", fc.clone()));
    }
    if !eval.limit_summary.is_empty() {
        details.push(("Its limit:", eval.limit_summary.clone()));
    }
    details.push(("The setting to change:", eval.remediation.clone()));

    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(subject));
    vars.insert(
        "badgeType".to_string(),
        json!(if eval.is_critical {
            "critical"
        } else {
            "warning"
        }),
    );
    vars.insert(
        "badgeText".to_string(),
        json!(if eval.is_critical {
            "Capacity Critical"
        } else {
            "Capacity Warning"
        }),
    );
    vars.insert("oneuptimeHost".to_string(), json!(host));
    vars.insert("homeURL".to_string(), json!(base_url));
    vars.insert("healthPageLink".to_string(), json!(health_link));
    vars.insert("healthPageButtonText".to_string(), json!("View Capacity"));
    vars.insert("remediation".to_string(), json!(eval.remediation));
    for (idx, (title, text)) in details.into_iter().take(6).enumerate() {
        let n = idx + 1;
        vars.insert(format!("detail{n}Title"), json!(title));
        vars.insert(format!("detail{n}Text"), json!(text));
    }

    let mut attempted = 0u64;
    let mut succeeded = 0u64;
    let mut failed_cnt = 0u64;

    for (user_id, email, lang) in admins {
        attempted += 1;
        let envelope = EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("InstanceCapacityWarning.hbs".to_string()),
            vars: vars.clone(),
            body: None,
            language: (lang != "en").then_some(lang),
        };
        let about = NotificationAbout {
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let out = dispatcher.send_email(&email, envelope, &about, None).await;
        if out.sent {
            succeeded += 1;
        } else {
            failed_cnt += 1;
        }
    }

    (attempted, succeeded, failed_cnt)
}

async fn send_capacity_resolved_to_master_admins(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    eval: &CapacityEvaluation,
    lasted_ms: f64,
) -> (u64, u64, u64) {
    let admins = load_master_admins(&deps.pool).await;
    if admins.is_empty() {
        return (0, 0, 0);
    }

    let host = deps.env.get_non_empty("HOST").unwrap_or_default();
    let base_url = if host.is_empty() {
        String::new()
    } else {
        deps.public_base_url().trim_end_matches('/').to_string()
    };
    let raw_subject = if eval.is_not_applicable {
        format!(
            "{} capacity notification no longer applies",
            eval.kind.title()
        )
    } else {
        format!("Healthy again: {}", eval.kind.title())
    };
    let subject = if host.is_empty() {
        raw_subject
    } else {
        format!("{raw_subject} on {host}")
    };

    let base_msg = if eval.is_not_applicable {
        format!(
            "{} capacity notification no longer applies.",
            eval.kind.title()
        )
    } else {
        format!(
            "{} is healthy again. {} It lasted {}.",
            eval.kind.title(),
            eval.measure,
            format_duration_ms(lasted_ms)
        )
    };
    let mut html = safe_html_escape(&base_msg);
    if !base_url.is_empty() {
        let link = format!("{base_url}/admin/health/capacity");
        html.push_str(&format!(
            "<br/><br/><a href=\"{}\">View Capacity</a>",
            safe_html_escape(&link)
        ));
    }

    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(subject));
    vars.insert("message".to_string(), json!(html));

    let mut attempted = 0u64;
    let mut succeeded = 0u64;
    let mut failed_cnt = 0u64;

    for (user_id, email, lang) in admins {
        attempted += 1;
        let envelope = EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars: vars.clone(),
            body: None,
            language: (lang != "en").then_some(lang),
        };
        let about = NotificationAbout {
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let out = dispatcher.send_email(&email, envelope, &about, None).await;
        if out.sent {
            succeeded += 1;
        } else {
            failed_cnt += 1;
        }
    }

    (attempted, succeeded, failed_cnt)
}

// ============================================================================
// Hourly InstanceCapacitySample Recording & 400-Day Pruning
// ============================================================================

async fn record_and_prune_samples(
    pool: &PgPool,
    samples: &[CapacitySampleReading],
    now: DateTime<Utc>,
) -> Result<(u64, u64), sqlx::Error> {
    if samples.is_empty() {
        return Ok((0, 0));
    }

    let recent_cutoff = now - ChronoDuration::minutes(SAMPLE_THROTTLE_MINUTES);
    let recent_rows: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT DISTINCT "check", "scope"
           FROM "InstanceCapacitySample"
           WHERE "deletedAt" IS NULL
             AND "sampledAt" > $1"#,
    )
    .bind(recent_cutoff)
    .fetch_all(pool)
    .await?;

    let recent: HashSet<(String, String)> = recent_rows.into_iter().collect();
    let mut written = 0u64;

    for sample in samples {
        if sample.scope.is_empty() || sample.scope.len() > 500 || !sample.value.is_finite() {
            continue;
        }
        if recent.contains(&(sample.check.to_string(), sample.scope.clone())) {
            continue;
        }
        sqlx::query(
            r#"INSERT INTO "InstanceCapacitySample"
               ("_id", "createdAt", "updatedAt", "version", "check", "scope", "value", "limit", "sampledAt")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4::float8::numeric, $5::float8::numeric, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(sample.check)
        .bind(&sample.scope)
        .bind(sample.value)
        .bind(sample.limit.filter(|v| v.is_finite()))
        .bind(now)
        .execute(pool)
        .await?;
        written += 1;
    }

    let prune_cutoff = now - ChronoDuration::days(SAMPLE_RETENTION_DAYS);
    let mut pruned = 0u64;
    for _ in 0..DELETE_MAX_BATCHES {
        let res = sqlx::query(
            r#"DELETE FROM "InstanceCapacitySample"
               WHERE "_id" IN (
                 SELECT "_id" FROM "InstanceCapacitySample"
                 WHERE "sampledAt" < $1
                 ORDER BY "_id" ASC
                 LIMIT $2
               )"#,
        )
        .bind(prune_cutoff)
        .bind(DELETE_BATCH_SIZE)
        .execute(pool)
        .await?;
        let n = res.rows_affected();
        pruned = pruned.saturating_add(n);
        if (n as i64) < DELETE_BATCH_SIZE {
            break;
        }
    }

    Ok((written, pruned))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use ou_config::EnvSource;
    use std::sync::Arc;
    use tokio::sync::Mutex as TokioMutex;

    #[test]
    fn byte_quantity_and_valkey_info_and_forecast_parsers_work() {
        assert_eq!(parse_byte_quantity("1024"), Some(1024));
        assert_eq!(parse_byte_quantity("25Gi"), Some(25 * 1024 * 1024 * 1024));
        assert_eq!(parse_byte_quantity("500Mi"), Some(500 * 1024 * 1024));
        assert_eq!(parse_byte_quantity("10G"), Some(10_000_000_000));
        assert_eq!(parse_byte_quantity("0"), None);
        assert_eq!(parse_byte_quantity(""), None);

        let info = "# Memory\r\nused_memory:1048576\r\nmaxmemory:2097152\r\n";
        assert_eq!(parse_valkey_info_memory(info), Some((1_048_576, 2_097_152)));

        // Valkey hysteresis & critical thresholds
        let unlimited = evaluate_valkey_memory_reading("Valkey", 100, 0, 85.0, false);
        assert_eq!(unlimited.state, CapacityState::NearLimit);
        assert!(!unlimited.is_critical);

        let hyst_keep = evaluate_valkey_memory_reading("Valkey", 65, 100, 85.0, true);
        assert_eq!(hyst_keep.state, CapacityState::NearLimit);
        let hyst_clear = evaluate_valkey_memory_reading("Valkey", 59, 100, 85.0, true);
        assert_eq!(hyst_clear.state, CapacityState::Healthy);
        let crit = evaluate_valkey_memory_reading("Valkey", 86, 100, 85.0, false);
        assert_eq!(crit.state, CapacityState::NearLimit);
        assert!(crit.is_critical);

        // Forecast median daily growth: +10/day with 50 remaining -> 5 days
        let base = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        let pts = vec![
            (base, 10.0),
            (base + ChronoDuration::days(1), 20.0),
            (base + ChronoDuration::days(2), 30.0),
            (base + ChronoDuration::days(3), 40.0),
            (base + ChronoDuration::days(4), 50.0),
        ];
        let days = forecast_days_until_full(&pts, 50.0, 100.0);
        assert_eq!(days, Some(5.0));
    }

    #[derive(Debug, Default)]
    struct CapTestMailTransport {
        sent: Arc<TokioMutex<Vec<(String, String)>>>,
    }

    #[async_trait::async_trait]
    impl ou_notifications::email::MailTransport for CapTestMailTransport {
        fn provider_name(&self) -> &'static str {
            "cap-test"
        }

        async fn send_mail(
            &self,
            msg: &ou_notifications::email::EmailMessage,
        ) -> Result<Option<String>, ou_notifications::email::EmailError> {
            self.sent
                .lock()
                .await
                .push((msg.to.clone(), msg.subject.clone()));
            Ok(Some("cap-msg-id".to_string()))
        }
    }

    #[derive(Debug)]
    struct CapTestMailTransports {
        sent: Arc<TokioMutex<Vec<(String, String)>>>,
    }

    #[async_trait::async_trait]
    impl ou_notifications::email_service::MailTransports for CapTestMailTransports {
        async fn transport(
            &self,
            _server: &ou_notifications::email_settings::EmailServer,
            _timeout: Option<Duration>,
        ) -> Result<
            Box<dyn ou_notifications::email::MailTransport>,
            ou_notifications::email_service::EmailSendError,
        > {
            Ok(Box::new(CapTestMailTransport {
                sent: Arc::clone(&self.sent),
            }))
        }

        fn server_sendgrid(
            &self,
            _config: &ou_notifications::email_settings::SendGridConfig,
        ) -> Box<dyn ou_notifications::email::MailTransport> {
            Box::new(CapTestMailTransport {
                sent: Arc::clone(&self.sent),
            })
        }
    }

    #[tokio::test]
    async fn live_pg_instance_capacity_warns_escalates_resolves_records_and_prunes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let sent = Arc::new(TokioMutex::new(Vec::new()));
        let pg_service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let mail_service = Arc::new(ou_notifications::email_service::MailService::new(
            Arc::new(ou_notifications::email_store::PgEmailStore::new(
                Arc::clone(&pg_service),
            )),
            Arc::new(CapTestMailTransports {
                sent: Arc::clone(&sent),
            }),
            ou_notifications::email_settings::ServerEmailEnvironmentReading {
                is_set: true,
                server_type: Some(ou_notifications::email_settings::EmailServerType::Sendgrid),
                settings: Some(ou_notifications::email_settings::ServerEmailSettings {
                    email_server_type: Some("Sendgrid".to_string()),
                    sendgrid_api_key: Some("SG.cap-test".to_string()),
                    sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
                    sendgrid_from_name: Some("OneUptime".to_string()),
                    ..ou_notifications::email_settings::ServerEmailSettings::default()
                }),
                problems: Vec::new(),
                ignored: Vec::new(),
            },
            ou_notifications::email_templates::EmailRenderSettings::default(),
            "https://oneuptime.test/admin".to_string(),
        ));

        // Seed an active master admin
        let admin_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin")
               VALUES ($1, 1, 'admin@oneuptime.test', 'Master Admin', $2, TRUE)"#,
        )
        .bind(admin_id)
        .bind(format!("admin-{}", admin_id.simple()))
        .execute(&pool)
        .await?;

        // Seed an old InstanceCapacitySample (>400 days) to prove pruning works
        let old_sample_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "InstanceCapacitySample"
               ("_id", "version", "check", "scope", "value", "limit", "sampledAt")
               VALUES ($1, 1, 'postgres-connections', 'postgres', 1, 100, $2)"#,
        )
        .bind(old_sample_id)
        .bind(Utc::now() - ChronoDuration::days(410))
        .execute(&pool)
        .await?;

        // Ensure ou_jobs exists and insert a stale WorkerCritical job waiting 10 minutes (warning, not critical!)
        let queue = ou_jobs::PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
               VALUES ('WorkerCritical', '{"jobName":"Test:Backlog"}'::jsonb, 'queued', NOW() - interval '10 minutes')"#,
        )
        .execute(&pool)
        .await?;

        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(128));
        let env = EnvSource::from_pairs([("HOST", "status.acme.test")]);
        let deps = ExecutorDeps::new(pool.clone(), pg_service, Arc::clone(&cache))
            .with_env(Arc::new(env))
            .with_mail_service(mail_service);

        // Pass 1: Warning -> NotificationActive, warning email sent, samples written, old sample pruned, dead-man switch stamped!
        let run1 = evaluate_instance_capacity(&deps, &JobDeadline::none()).await?;
        assert_eq!(run1.checks_evaluated, 6);
        assert!(run1.notifications_written >= 1);
        assert!(run1.samples_written >= 1);
        assert_eq!(run1.samples_pruned, 1);

        let stamp = cache.get(OWN_CHECK_INSTANCE_CAPACITY_KEY).await?;
        assert!(stamp.is_some());

        let old_exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(SELECT 1 FROM "InstanceCapacitySample" WHERE "_id" = $1)"#,
        )
        .bind(old_sample_id)
        .fetch_one(&pool)
        .await?;
        assert!(!old_exists);

        {
            let emails = sent.lock().await;
            assert_eq!(emails.len(), 1);
            assert_eq!(emails[0].0, "admin@oneuptime.test");
            assert!(
                emails[0]
                    .1
                    .contains("ACTION REQUIRED: Background jobs are falling behind"),
                "{}",
                emails[0].1
            );
            assert!(
                emails[0].1.contains("on status.acme.test"),
                "{}",
                emails[0].1
            );
        }

        // Pass 2: Escalate job wait to 70 minutes (>60m critical line) -> critical escalation email!
        sqlx::query(
            r#"UPDATE "ou_jobs" SET "available_at" = NOW() - interval '70 minutes' WHERE "queue" = 'WorkerCritical'"#,
        )
        .execute(&pool)
        .await?;
        let _ = evaluate_instance_capacity(&deps, &JobDeadline::none()).await?;
        assert_eq!(
            sent.lock().await.len(),
            2,
            "critical escalation should send second email"
        );

        // Pass 3: Drain queue -> Resolved row + Healthy again email!
        sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "queue" = 'WorkerCritical'"#)
            .execute(&pool)
            .await?;
        let _ = evaluate_instance_capacity(&deps, &JobDeadline::none()).await?;
        {
            let emails = sent.lock().await;
            assert_eq!(emails.len(), 3, "recovery should send Healthy again email");
            assert!(
                emails[2].1.contains("Healthy again: Background jobs"),
                "{}",
                emails[2].1
            );
        }

        let latest_st: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "InstanceHealthLog"
               WHERE "eventType" = 'QueueBacklogNotification'
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(latest_st, "Resolved");

        Ok(())
    }

    /// Regression test for `#14407` Finding 3: `read_probe_backlog_capacity`
    /// matches lowercase `Probe.connectionStatus = 'connected'`.
    #[tokio::test]
    async fn probe_backlog_recognizes_lowercase_connected_status(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pg_service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(pool.clone(), pg_service, cache);

        let probe_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe"
               ("_id", "version", "key", "name", "slug", "probeVersion",
                "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors", "connectionStatus")
               VALUES ($1, 1, 'probe-key-1', 'Global US', $2, '18.7.0',
                       TRUE, TRUE, 'Connected')"#,
        )
        .bind(probe_id)
        .bind(format!("global-us-{}", probe_id.simple()))
        .execute(&pool)
        .await?;

        // Wrong-cased `'Connected'` does NOT match the canonical `'connected'` status,
        // so `connected_ids` is empty and the check holds `CapacityState::Unknown`.
        let (wrong_case_eval, _) = read_probe_backlog_capacity(&deps, Utc::now(), false).await;
        assert_eq!(
            wrong_case_eval.state,
            CapacityState::Unknown,
            "non-canonical 'Connected' should not match connected global probes"
        );

        sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'connected' WHERE "_id" = $1"#)
            .bind(probe_id)
            .execute(&pool)
            .await?;

        let (eval, samples) = read_probe_backlog_capacity(&deps, Utc::now(), false).await;
        assert!(
            !eval.is_not_applicable,
            "connected global probe with lowercase 'connected' must be recognized"
        );
        assert_eq!(eval.state, CapacityState::Healthy);
        assert_eq!(eval.metadata["connectedProbes"], 1);
        assert!(
            eval.measure
                .contains("No global probe has a monitor to check yet."),
            "unexpected measure: {}",
            eval.measure
        );
        assert!(samples.is_empty());
        Ok(())
    }
}
