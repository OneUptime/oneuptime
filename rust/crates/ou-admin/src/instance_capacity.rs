//! What this server is about to run out of, as OneUptime Health > Capacity
//! reads it (#14868): Node's `InstanceCapacityUtil.evaluate`
//! (`Types/InstanceCapacity/InstanceCapacity.ts`), its forecasts
//! (`InstanceCapacityForecast.ts`, `Capacity/GrowthForecast.ts`) and the
//! answer of `GET /api/admin/health/capacity` (`getInstanceCapacityAnswer`,
//! `withInstanceCapacityOutlook`).
//!
//! Each of the six limits - Valkey's memory, the background jobs' wait,
//! PostgreSQL's connections and disk, ClickHouse's disks and the global
//! probes' late monitors - is judged from what the server read
//! ([`CapacityFacts`], read by `instance_capacity_facts`): near its limit
//! from one value, and healthy again only below a lower one while its
//! notification is open, so a value that hovers at the line is told once.
//! A part that could not be read leaves its check Unknown, never healthy.
//!
//! The answer carries each result in the keys the Capacity page parses
//! (`InstanceCapacityUtil.parseAnswer`): the check, its state, what it
//! describes, the setting that gives it room, and - from the hourly samples
//! the Workers keep - its last 30 days and when it runs out at the median of
//! its daily changes.
//!
//! Pure: the readers and the route are elsewhere.

use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use ou_config::setup::InstallKind;
use serde::Serialize;

pub use crate::pgbouncer_pools::{
    is_pgbouncer_near_limit, PgBouncerReading, PGBOUNCER_WAIT_CRITICAL_MS,
    PGBOUNCER_WAIT_NEAR_LIMIT_MS,
};
pub use crate::postgres_health::PostgresVolumeSource;

/// A day, in milliseconds (`DAY_IN_MS`).
pub const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

/// Past a year out, a limit is said not to be growing
/// (`GROWTH_FORECAST_MAXIMUM_DAYS`).
pub const GROWTH_FORECAST_MAXIMUM_DAYS: f64 = 365.0;

/// How far back a limit's trend goes (`INSTANCE_CAPACITY_TREND_DAYS`), and
/// the stretch each of its points is the last sample of
/// (`INSTANCE_CAPACITY_TREND_POINT_MS`).
pub const TREND_DAYS: i64 = 30;
pub const TREND_POINT_MS: i64 = 6 * 60 * 60 * 1000;

/// The daily changes a forecast is the median of: the last two weeks, and
/// at least three of them (`INSTANCE_CAPACITY_FORECAST_DAYS`,
/// `INSTANCE_CAPACITY_FORECAST_MINIMUM_CHANGES`).
pub const FORECAST_DAYS: f64 = 14.0;
pub const FORECAST_MINIMUM_CHANGES: usize = 3;

/// ClickHouse's disk: near its limit once forecast to fill within two
/// weeks, healthy again (by its forecast) from three, and critical within
/// three days (`CLICKHOUSE_DISK_FORECAST_*_DAYS`).
pub const CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS: f64 = 14.0;
pub const CLICKHOUSE_DISK_FORECAST_HEALTHY_FROM_DAYS: f64 = 21.0;
pub const CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS: f64 = 3.0;

/// Valkey's memory: near the limit at 70% of maxmemory, healthy again below
/// 60% (`HealthThresholds`).
pub const VALKEY_MEMORY_NEAR_LIMIT_PERCENT: f64 = 70.0;
pub const VALKEY_MEMORY_HEALTHY_BELOW_PERCENT: f64 = 60.0;

/// PostgreSQL's connections: near the limit at 80% of what OneUptime's role
/// can open, healthy again below 70%.
pub const POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT: f64 = 80.0;
pub const POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT: f64 = 70.0;

/// PostgreSQL's disk: near the limit at 80% of its volume, healthy again
/// below 75% (`POSTGRES_DISK_WARN_PERCENT`).
pub const POSTGRES_DISK_NEAR_LIMIT_PERCENT: f64 = 80.0;
pub const POSTGRES_DISK_HEALTHY_BELOW_PERCENT: f64 = 75.0;

/// ClickHouse's disk: near the limit from the ClickHouse page's threshold,
/// 80% unless a master admin changed it, healthy again five points below
/// it, critical from 90% or the threshold when it is higher.
pub const CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT: f64 = 80.0;
pub const CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT: f64 = 5.0;
pub const CLICKHOUSE_DISK_CRITICAL_PERCENT: f64 = 90.0;

/// Global probes: a monitor is late once its check is five minutes past
/// due; a probe is near its limit once 10% of its monitors are late, and at
/// least ten of them, healthy again below 2%.
pub const PROBE_MONITOR_LATE_AFTER_MS: i64 = 5 * 60 * 1000;
pub const PROBE_BACKLOG_NEAR_LIMIT_PERCENT: f64 = 10.0;
pub const PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS: f64 = 10.0;
pub const PROBE_BACKLOG_HEALTHY_BELOW_PERCENT: f64 = 2.0;

/// A queue's oldest job waited past this is critical (`QUEUE_WAIT_FIX_AFTER_MS`).
pub const QUEUE_BACKLOG_CRITICAL_MS: f64 = 60.0 * 60.0 * 1000.0;

/// Bulk telemetry's queue (`INSTANCE_CAPACITY_TELEMETRY_QUEUE`).
pub const TELEMETRY_QUEUE: &str = "Telemetry";

/// The queues whose oldest job is read (`INSTANCE_CAPACITY_QUEUES`).
pub const CAPACITY_QUEUES: [&str; 7] = [
    TELEMETRY_QUEUE,
    "MonitorIngest",
    "Worker",
    "WorkerCritical",
    "WorkerNotifications",
    "TelemetryMonitorEvaluation",
    "RecordCreatedFollowUp",
];

/// PostgreSQL's connections, of which there is one (`POSTGRES_CONNECTIONS_SCOPE`).
pub const POSTGRES_CONNECTIONS_SCOPE: &str = "postgres";
/// PostgreSQL's volume (`POSTGRES_DISK_SCOPE`).
pub const POSTGRES_DISK_SCOPE: &str = "postgres-volume";

/// One of the six checks (`InstanceCapacityCheck`), in the page's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityCheck {
    ValkeyMemory,
    QueueBacklog,
    PostgresConnections,
    PostgresDisk,
    ClickhouseDisk,
    ProbeBacklog,
}

impl CapacityCheck {
    /// Every check, in the order the page lists them (`INSTANCE_CAPACITY_CHECKS`).
    pub const ALL: [Self; 6] = [
        Self::ValkeyMemory,
        Self::QueueBacklog,
        Self::PostgresConnections,
        Self::PostgresDisk,
        Self::ClickhouseDisk,
        Self::ProbeBacklog,
    ];

    /// Its value, as samples and the page keep it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ValkeyMemory => "valkey-memory",
            Self::QueueBacklog => "queue-backlog",
            Self::PostgresConnections => "postgres-connections",
            Self::PostgresDisk => "postgres-disk",
            Self::ClickhouseDisk => "clickhouse-disk",
            Self::ProbeBacklog => "probe-backlog",
        }
    }

    /// Its notification's stream in the instance health log
    /// (`INSTANCE_CAPACITY_EVENT_TYPES`).
    pub const fn event_type(self) -> &'static str {
        match self {
            Self::ValkeyMemory => "ValkeyCapacityNotification",
            Self::QueueBacklog => "QueueBacklogNotification",
            Self::PostgresConnections => "PostgresConnectionCapacityNotification",
            Self::PostgresDisk => "PostgresDiskCapacityNotification",
            Self::ClickhouseDisk => "ClickHouseCapacityNotification",
            Self::ProbeBacklog => "ProbeBacklogNotification",
        }
    }
}

/// Where a check stands (`InstanceCapacityState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityState {
    Healthy,
    NearLimit,
    /// Its datastore could not be read: nothing is said either way.
    Unknown,
}

/// The setting that gives a check more room (`InstanceCapacitySetting`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum CapacitySetting {
    #[serde(rename = "valkey-memory")]
    ValkeyMemory,
    #[serde(rename = "workers")]
    Workers,
    #[serde(rename = "telemetry-writers")]
    TelemetryWriters,
    #[serde(rename = "pgbouncer")]
    PgBouncer,
    #[serde(rename = "pgbouncer-pools")]
    PgBouncerPools,
    #[serde(rename = "postgres-disk-chart")]
    PostgresDiskChart,
    #[serde(rename = "postgres-disk-cnpg")]
    PostgresDiskCnpg,
    #[serde(rename = "postgres-disk-external")]
    PostgresDiskExternal,
    #[serde(rename = "clickhouse-disk-kubernetes")]
    ClickhouseDiskKubernetes,
    #[serde(rename = "clickhouse-disk-docker-compose")]
    ClickhouseDiskDockerCompose,
    #[serde(rename = "clickhouse-disk")]
    ClickhouseDisk,
    #[serde(rename = "probe-capacity")]
    ProbeCapacity,
}

/// A Valkey this server uses (`InstanceCapacityValkey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityValkey {
    Valkey,
    QueueValkey,
}

impl CapacityValkey {
    /// Its value: a Valkey's samples are kept under it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Valkey => "valkey",
            Self::QueueValkey => "queue-valkey",
        }
    }
}

/// Who runs the background jobs (`QueueJobsRunBy`), which the Workers
/// setting is worded for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueueJobsRunBy {
    App,
    Workers,
    CriticalWorkers,
}

impl QueueJobsRunBy {
    /// Its value, as the page and OneUptime Health's catalogue keep it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Workers => "workers",
            Self::CriticalWorkers => "critical-workers",
        }
    }
}

/// How long a queue's oldest job may wait (`QueueWaitLimit`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QueueWaitLimit {
    pub near_limit_ms: f64,
    pub healthy_below_ms: f64,
}

/// A queue's own wait limit, or the default's: paging, the probes'
/// results, the telemetry monitors' evaluations and new records'
/// follow-ups cannot wait the ten minutes bulk telemetry can
/// (`getQueueWaitLimit`, `QUEUE_WAIT_LIMITS`).
pub fn queue_wait_limit(queue: &str) -> QueueWaitLimit {
    const MINUTE: f64 = 60.0 * 1000.0;
    match queue {
        "WorkerCritical"
        | "MonitorIngest"
        | "TelemetryMonitorEvaluation"
        | "RecordCreatedFollowUp" => QueueWaitLimit {
            near_limit_ms: 2.0 * MINUTE,
            healthy_below_ms: 0.5 * MINUTE,
        },
        "WorkerNotifications" => QueueWaitLimit {
            near_limit_ms: 5.0 * MINUTE,
            healthy_below_ms: MINUTE,
        },
        _ => QueueWaitLimit {
            near_limit_ms: 10.0 * MINUTE,
            healthy_below_ms: 2.0 * MINUTE,
        },
    }
}

/// The default queue's near-limit wait (`QUEUE_BACKLOG_NEAR_LIMIT_MS`): what
/// a queue's forecast runs to.
pub const QUEUE_BACKLOG_NEAR_LIMIT_MS: f64 = 10.0 * 60.0 * 1000.0;

/// Whether a queue's oldest job has waited past its limit
/// (`isQueueWaitNearLimit`).
pub fn is_queue_wait_near_limit(queue: &str, oldest_waiting_ms: f64, was_near_limit: bool) -> bool {
    let limit = queue_wait_limit(queue);
    if was_near_limit {
        oldest_waiting_ms >= limit.healthy_below_ms
    } else {
        oldest_waiting_ms >= limit.near_limit_ms
    }
}

/// How far past its own limit a queue's oldest job has waited
/// (`getQueueWaitShareOfLimit`).
pub fn queue_wait_share_of_limit(queue: &str, oldest_waiting_ms: f64) -> f64 {
    oldest_waiting_ms / queue_wait_limit(queue).near_limit_ms
}

// ============================================================================
// What was read
// ============================================================================

/// What one Valkey said of its memory (`InstanceCapacityValkeyReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct ValkeyReading {
    pub instance: CapacityValkey,
    /// None: this Valkey could not be read.
    pub used_bytes: Option<f64>,
    /// Its maxmemory: 0 when it has none. None: it could not be read.
    pub max_bytes: Option<f64>,
}

/// How long one queue's oldest waiting job has waited (`InstanceCapacityQueueReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct QueueReading {
    pub queue: String,
    /// 0 when no job waits. None: the queue could not be read.
    pub oldest_waiting_ms: Option<f64>,
}

/// PostgreSQL's connections in use, against what OneUptime's role can open
/// (`InstanceCapacityPostgresReading`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PostgresReading {
    pub in_use: f64,
    pub max: f64,
}

/// PostgreSQL's volume and what its databases and WAL take of it
/// (`InstanceCapacityPostgresDiskReading`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PostgresDiskReading {
    /// None: the install does not tell the size of the volume.
    pub total_bytes: Option<f64>,
    /// None: its databases could not be read.
    pub used_bytes: Option<f64>,
    pub source: Option<PostgresVolumeSource>,
}

/// One writable local ClickHouse disk (`InstanceCapacityClickhouseDiskReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClickhouseDiskReading {
    pub host: String,
    pub disk_name: String,
    pub used_bytes: f64,
    pub total_bytes: f64,
    /// When it fills, where that was read.
    pub forecast: Option<CapacityForecast>,
}

/// ClickHouse's writable local disks, of the replicas that answered.
#[derive(Debug, Clone, PartialEq)]
pub struct ClickhouseDisks {
    pub readings: Vec<ClickhouseDiskReading>,
    /// Whether a replica did not answer, whose disks are not among them.
    pub is_partial: bool,
}

/// What the ClickHouse page sets for its disk (`InstanceCapacityClickhouseDiskSettings`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClickhouseDiskSettings {
    pub is_notification_on: bool,
    pub near_limit_percent: f64,
}

/// One connected global probe's monitors, and how many are late
/// (`InstanceCapacityProbeReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeReading {
    pub probe_id: String,
    pub probe_name: String,
    pub monitors: f64,
    pub late: f64,
}

/// What the server read (`InstanceCapacityFacts`), each part none where it
/// could not be read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CapacityFacts {
    /// Whether the server runs without a Valkey, as Docker Compose installs one server.
    pub is_without_valkey: bool,
    /// One a Valkey; empty when none could be read.
    pub valkey: Vec<ValkeyReading>,
    /// One a queue; empty when the queues could not be read.
    pub queues: Vec<QueueReading>,
    pub postgres: Option<PostgresReading>,
    /// PgBouncer's pools, where OneUptime reaches PostgreSQL through it
    /// (`#12913`): `None` when PostgreSQL is reached directly, `Some(None)`
    /// when PgBouncer could not be read, `Some(Some(reading))` when read.
    pub pgbouncer: Option<Option<PgBouncerReading>>,
    /// PostgreSQL's disk; none when it could not be read.
    pub postgres_disk: Option<PostgresDiskReading>,
    /// ClickHouse's writable local disks; none when they could not be read.
    pub clickhouse_disks: Option<ClickhouseDisks>,
    /// The ClickHouse page's settings; none: the defaults.
    pub clickhouse_disk_settings: Option<ClickhouseDiskSettings>,
    /// The connected global probes; none when they could not be read.
    pub probes: Option<Vec<ProbeReading>>,
    /// Whether the server has a global probe at all; none: unknown.
    pub has_global_probes: Option<bool>,
    /// Whether the telemetry writers turned inserts away lately.
    pub is_telemetry_writer_shedding: bool,
    /// The share of Valkey's maxmemory from which ingest refuses bulk
    /// telemetry; 0 when it never does.
    pub valkey_refuse_percent: f64,
    /// How the server was installed, which each setting is worded for.
    pub install_kind: Option<InstallKind>,
    /// Who runs the background jobs.
    pub queue_jobs_run_by: Option<QueueJobsRunBy>,
    /// The critical queues the install leaves to critical workers.
    pub critical_worker_queues: Vec<String>,
}

/// Whether each check was near its limit when it was last evaluated
/// (`InstanceCapacityNearLimitBefore`): its notification is open.
pub type NearLimitBefore = HashMap<CapacityCheck, bool>;

// ============================================================================
// The answer
// ============================================================================

/// The Valkey a result describes (`InstanceCapacityValkeyDetail`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ValkeyDetail {
    pub instance: CapacityValkey,
    pub used_bytes: f64,
    /// 0: no maxmemory.
    pub max_bytes: f64,
    /// None when it has no maxmemory.
    pub percent: Option<f64>,
}

/// The queue a result describes (`InstanceCapacityQueueDetail`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueDetail {
    pub queue: String,
    pub oldest_waiting_ms: f64,
}

/// PostgreSQL's connections (`InstanceCapacityPostgresDetail`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PostgresDetail {
    pub in_use: f64,
    pub max: f64,
    pub percent: f64,
}

/// What PostgreSQL's databases and WAL take of its volume
/// (`InstanceCapacityPostgresDiskDetail`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PostgresDiskDetail {
    pub used_bytes: f64,
    pub total_bytes: f64,
    pub percent: f64,
}

/// The ClickHouse disk a result describes (`InstanceCapacityClickhouseDiskDetail`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickhouseDiskDetail {
    pub host: String,
    pub disk_name: String,
    pub used_bytes: f64,
    pub total_bytes: f64,
    pub percent: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forecast: Option<CapacityForecast>,
}

/// The global probe a result describes (`InstanceCapacityProbeDetail`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeDetail {
    pub probe_id: String,
    pub probe_name: String,
    pub monitors: f64,
    pub late: f64,
    pub percent: f64,
}

/// When a limit runs out (`GrowthForecast`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Growth {
    /// At its limit already.
    Full,
    Days(f64),
    /// Flat or shrinking, or so slow it would take more than a year.
    NotGrowing,
    /// Too little of it to tell, which is what a new server says.
    NotEnoughHistory,
}

/// What a forecast was read from (`InstanceCapacityForecastBasis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForecastBasis {
    /// What a day of telemetry takes on a ClickHouse disk.
    Partitions,
    /// The hourly samples' daily changes.
    Samples,
}

/// When a limit runs out, and at what rate (`InstanceCapacityForecast`).
#[derive(Debug, Clone, PartialEq)]
pub struct CapacityForecast {
    pub growth: Growth,
    /// How much it grows a day, in its own unit; none when not known.
    pub per_day: Option<f64>,
    pub basis: Option<ForecastBasis>,
    /// When it reaches its limit, for days.
    pub full_at: Option<String>,
    /// ClickHouse's disks: what disk usage settles at under its rate and retention
    /// (`Some(Some(bytes))` when it settles, `Some(None)` when it does not settle,
    /// `None` when omitted for non-partition forecasts).
    pub settles_at: Option<Option<f64>>,
}

impl Serialize for CapacityForecast {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        match self.growth {
            Growth::Full => map.serialize_entry("state", "full")?,
            Growth::Days(days) => {
                map.serialize_entry("state", "days")?;
                map.serialize_entry("days", &days)?;
            }
            Growth::NotGrowing => map.serialize_entry("state", "not-growing")?,
            Growth::NotEnoughHistory => map.serialize_entry("state", "not-enough-history")?,
        }
        map.serialize_entry("perDay", &self.per_day)?;
        map.serialize_entry("basis", &self.basis)?;
        if let Some(full_at) = &self.full_at {
            map.serialize_entry("fullAt", full_at)?;
        }
        if let Some(settles_at) = &self.settles_at {
            map.serialize_entry("settlesAt", settles_at)?;
        }
        map.end()
    }
}

/// One point of a limit's trend: the last sample of its stretch
/// (`InstanceCapacityTrendPoint`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TrendPoint {
    /// Milliseconds since 1970.
    pub time: i64,
    pub value: f64,
    /// Where its limit was, in the same unit; none when it had none.
    pub limit: Option<f64>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One check's outcome (`InstanceCapacityResult`), in the keys the page parses.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityResult {
    pub check: CapacityCheck,
    pub state: CapacityState,
    /// Unknown only: nothing is left to measure.
    #[serde(skip_serializing_if = "is_false")]
    pub is_not_applicable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valkey: Option<ValkeyDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<QueueDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postgres: Option<PostgresDetail>,
    /// Behind PgBouncer (`#12913`): its pools, in place of PostgreSQL's count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pgbouncer: Option<PgBouncerReading>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postgres_disk: Option<PostgresDiskDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clickhouse_disk: Option<ClickhouseDiskDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<ProbeDetail>,
    /// Global probes only: how many connected global probes were read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected_probes: Option<usize>,
    pub setting: CapacitySetting,
    /// Valkey only: the share of maxmemory from which ingest refuses bulk
    /// telemetry on the Valkey named; 0: never.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refuse_percent: Option<f64>,
    /// ClickHouse's disk only: the share used it is near its limit from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub near_limit_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forecast: Option<CapacityForecast>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trend: Option<Vec<TrendPoint>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_kind: Option<InstallKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_jobs_run_by: Option<QueueJobsRunBy>,
}

impl CapacityResult {
    fn unknown(check: CapacityCheck, setting: CapacitySetting) -> Self {
        Self {
            check,
            state: CapacityState::Unknown,
            is_not_applicable: false,
            valkey: None,
            queue: None,
            postgres: None,
            pgbouncer: None,
            postgres_disk: None,
            clickhouse_disk: None,
            probe: None,
            connected_probes: None,
            setting,
            refuse_percent: None,
            near_limit_percent: None,
            forecast: None,
            trend: None,
            install_kind: None,
            queue_jobs_run_by: None,
        }
    }

    /// What of its check it describes, as its samples are kept
    /// (`InstanceCapacityUtil.getScope`).
    pub fn scope(&self) -> Option<String> {
        if let Some(valkey) = &self.valkey {
            return Some(valkey.instance.as_str().to_string());
        }
        if let Some(queue) = &self.queue {
            return Some(queue.queue.clone());
        }
        if self.postgres.is_some() {
            return Some(POSTGRES_CONNECTIONS_SCOPE.to_string());
        }
        if self.postgres_disk.is_some() {
            return Some(POSTGRES_DISK_SCOPE.to_string());
        }
        if let Some(disk) = &self.clickhouse_disk {
            return Some(clickhouse_disk_scope(&disk.host, &disk.disk_name));
        }
        self.probe.as_ref().map(|probe| probe.probe_id.clone())
    }

    /// The value it describes and its limit, in the unit its samples keep
    /// (`InstanceCapacityUtil.getCurrentValue`).
    pub fn current_value(&self) -> Option<(f64, Option<f64>)> {
        if let Some(valkey) = &self.valkey {
            return Some((
                valkey.used_bytes,
                (valkey.max_bytes > 0.0).then_some(valkey.max_bytes),
            ));
        }
        if let Some(queue) = &self.queue {
            return Some((queue.oldest_waiting_ms, Some(QUEUE_BACKLOG_NEAR_LIMIT_MS)));
        }
        if let Some(postgres) = &self.postgres {
            return Some((postgres.in_use, Some(postgres.max)));
        }
        if let Some(disk) = &self.postgres_disk {
            return Some((disk.used_bytes, Some(disk.total_bytes)));
        }
        if let Some(disk) = &self.clickhouse_disk {
            return Some((disk.used_bytes, Some(disk.total_bytes)));
        }
        self.probe.as_ref().map(|probe| {
            (
                probe.late,
                Some(probe_near_limit_late_monitors(probe.monitors)),
            )
        })
    }
}

/// The answer of `GET /api/admin/health/capacity` (`InstanceCapacityAnswer`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacityAnswer {
    pub results: Vec<CapacityResult>,
    pub checked_at: String,
}

/// A ClickHouse disk's scope: its node and its name, as the doctor names it
/// (`getClickhouseDiskScope`).
pub fn clickhouse_disk_scope(host: &str, disk_name: &str) -> String {
    [host, disk_name]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A series' key: a check's samples of one scope (`getInstanceCapacitySeriesKey`).
pub fn series_key(check: &str, scope: &str) -> String {
    format!("{check}\n{scope}")
}

/// How many late monitors a probe of `monitors` is near its limit from
/// (`getProbeNearLimitLateMonitors`): 10% of them, and at least ten.
pub fn probe_near_limit_late_monitors(monitors: f64) -> f64 {
    (monitors * PROBE_BACKLOG_NEAR_LIMIT_PERCENT / 100.0)
        .ceil()
        .max(PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS)
}

fn is_finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

/// Valkey's memory is something to fix from 85% of its maxmemory
/// (`VALKEY_MEMORY_FIX_PERCENT`).
pub const VALKEY_MEMORY_FIX_PERCENT: f64 = 85.0;
/// PostgreSQL's connections and disk are critical from 90%.
pub const POSTGRES_CONNECTIONS_CRITICAL_PERCENT: f64 = 90.0;
pub const POSTGRES_DISK_CRITICAL_PERCENT: f64 = 90.0;

/// Whether a result near its limit is critical in its email's badge
/// (`InstanceCapacityUtil.isCritical`): Valkey from 85% of its maxmemory or
/// already refusing bulk telemetry, a queue whose oldest job waited an hour,
/// PostgreSQL's connections and disk from 90%, and ClickHouse's disk from its
/// critical line or forecast to fill within three days.
pub fn is_critical(result: &CapacityResult) -> bool {
    if result.state != CapacityState::NearLimit {
        return false;
    }
    if let Some(disk) = &result.clickhouse_disk {
        let near = result
            .near_limit_percent
            .unwrap_or(CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT);
        return disk.percent >= clickhouse_disk_critical_percent(near)
            || forecast_days(disk.forecast.as_ref())
                .is_some_and(|days| days < CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS);
    }
    if let Some(valkey) = &result.valkey {
        // `isValkeyMemoryAtFixLine`: never for a Valkey with no maxmemory.
        if valkey.max_bytes <= 0.0 {
            return false;
        }
        let refuse = result.refuse_percent.unwrap_or(0.0);
        let percent = valkey.used_bytes / valkey.max_bytes * 100.0;
        return valkey.used_bytes >= valkey.max_bytes * VALKEY_MEMORY_FIX_PERCENT / 100.0
            || (refuse > 0.0 && percent >= refuse);
    }
    if let Some(queue) = &result.queue {
        return queue.oldest_waiting_ms >= QUEUE_BACKLOG_CRITICAL_MS;
    }
    if let Some(postgres) = &result.postgres {
        return postgres.percent >= POSTGRES_CONNECTIONS_CRITICAL_PERCENT;
    }
    if let Some(pgbouncer) = &result.pgbouncer {
        return pgbouncer.max_wait_ms >= PGBOUNCER_WAIT_CRITICAL_MS;
    }
    if let Some(disk) = &result.postgres_disk {
        return disk.percent >= POSTGRES_DISK_CRITICAL_PERCENT;
    }
    false
}

/// Whether a share is near its limit: from `near_limit` up while it was
/// not, and until it falls below `healthy_below` once it was
/// (`isPercentNearLimit`).
pub fn is_percent_near_limit(
    percent: f64,
    was_near_limit: bool,
    near_limit: f64,
    healthy_below: f64,
) -> bool {
    if was_near_limit {
        percent >= healthy_below
    } else {
        percent >= near_limit
    }
}

// ============================================================================
// Judging
// ============================================================================

/// Every check's outcome, in the page's order (`InstanceCapacityUtil.evaluate`).
pub fn evaluate(facts: &CapacityFacts, before: &NearLimitBefore) -> Vec<CapacityResult> {
    let was = |check: CapacityCheck| before.get(&check).copied().unwrap_or(false);
    let results = [
        if facts.is_without_valkey {
            without_valkey()
        } else {
            evaluate_valkey(
                &facts.valkey,
                facts.valkey_refuse_percent,
                was(CapacityCheck::ValkeyMemory),
            )
        },
        evaluate_queues(
            &facts.queues,
            facts.is_telemetry_writer_shedding,
            was(CapacityCheck::QueueBacklog),
        ),
        match &facts.pgbouncer {
            Some(reading) => {
                evaluate_pgbouncer(reading.as_ref(), was(CapacityCheck::PostgresConnections))
            }
            None => evaluate_postgres(facts.postgres, was(CapacityCheck::PostgresConnections)),
        },
        evaluate_postgres_disk(facts.postgres_disk, was(CapacityCheck::PostgresDisk)),
        evaluate_clickhouse_disks(
            facts.clickhouse_disks.as_ref(),
            facts.clickhouse_disk_settings,
            facts.install_kind,
            was(CapacityCheck::ClickhouseDisk),
        ),
        evaluate_probes(
            facts.probes.as_deref(),
            facts.has_global_probes,
            was(CapacityCheck::ProbeBacklog),
        ),
    ];
    // Each setting in this install's words (#12793), and the workers' in
    // the words of who runs the queue named (#12931, #12914).
    results
        .into_iter()
        .map(|mut result| {
            if facts.install_kind.is_some() {
                result.install_kind = facts.install_kind;
            }
            let run_by = match result.queue.as_ref() {
                Some(queue) if facts.critical_worker_queues.contains(&queue.queue) => {
                    Some(QueueJobsRunBy::CriticalWorkers)
                }
                _ => facts.queue_jobs_run_by,
            };
            if result.setting == CapacitySetting::Workers {
                result.queue_jobs_run_by = run_by;
            }
            result
        })
        .collect()
}

/// The fullest of some Valkeys, one with no maxmemory last (`fullestValkey`).
fn fullest_valkey(details: &[ValkeyDetail]) -> Option<&ValkeyDetail> {
    let mut fullest: Option<&ValkeyDetail> = None;
    for detail in details {
        if fullest
            .is_none_or(|fullest| detail.percent.unwrap_or(-1.0) > fullest.percent.unwrap_or(-1.0))
        {
            fullest = Some(detail);
        }
    }
    fullest
}

/// Valkey's memory on a server that runs without one: nothing to measure, so an open
/// notification of it resolves instead of being held.
pub fn without_valkey() -> CapacityResult {
    CapacityResult {
        is_not_applicable: true,
        ..CapacityResult::unknown(CapacityCheck::ValkeyMemory, CapacitySetting::ValkeyMemory)
    }
}

/// Valkey's memory, of every Valkey this server uses (`evaluateValkey`).
/// One near its limit - or with no maxmemory at all - is near the limit, and
/// the result names it; one that could not be read leaves the check Unknown
/// unless another is near. Ingest refuses bulk telemetry at
/// `refuse_percent` of the maxmemory of the Valkey that holds the queues,
/// so a result carries that share only when it names that Valkey, and
/// names it first once it is already refusing.
pub fn evaluate_valkey(
    readings: &[ValkeyReading],
    refuse_percent: f64,
    was_near_limit: bool,
) -> CapacityResult {
    let refuse_percent = if refuse_percent.is_finite() && refuse_percent > 0.0 {
        refuse_percent
    } else {
        0.0
    };
    let queues_valkey = if readings
        .iter()
        .any(|reading| reading.instance == CapacityValkey::QueueValkey)
    {
        CapacityValkey::QueueValkey
    } else {
        CapacityValkey::Valkey
    };
    let base = CapacityResult {
        refuse_percent: Some(refuse_percent),
        ..CapacityResult::unknown(CapacityCheck::ValkeyMemory, CapacitySetting::ValkeyMemory)
    };
    let is_ingest_measured =
        |detail: &ValkeyDetail| detail.instance == queues_valkey && detail.percent.is_some();
    let named = |state: CapacityState, detail: &ValkeyDetail| CapacityResult {
        state,
        valkey: Some(detail.clone()),
        refuse_percent: Some(if is_ingest_measured(detail) {
            refuse_percent
        } else {
            0.0
        }),
        ..base.clone()
    };

    let mut read = Vec::new();
    let mut is_any_unread = readings.is_empty();
    for reading in readings {
        let (Some(used), Some(max)) = (is_finite(reading.used_bytes), is_finite(reading.max_bytes))
        else {
            is_any_unread = true;
            continue;
        };
        if used < 0.0 || max < 0.0 {
            is_any_unread = true;
            continue;
        }
        read.push(ValkeyDetail {
            instance: reading.instance,
            used_bytes: used,
            max_bytes: max,
            percent: (max > 0.0).then_some(used / max * 100.0),
        });
    }

    let near_by_share: Vec<ValkeyDetail> = read
        .iter()
        .filter(|detail| {
            detail.percent.is_some_and(|percent| {
                is_percent_near_limit(
                    percent,
                    was_near_limit,
                    VALKEY_MEMORY_NEAR_LIMIT_PERCENT,
                    VALKEY_MEMORY_HEALTHY_BELOW_PERCENT,
                )
            })
        })
        .cloned()
        .collect();
    // The one ingest already refuses telemetry on, else the fullest.
    let refusing = near_by_share.iter().find(|detail| {
        is_ingest_measured(detail)
            && refuse_percent > 0.0
            && detail.percent.unwrap_or(0.0) >= refuse_percent
    });
    if let Some(nearest) = refusing.or_else(|| fullest_valkey(&near_by_share)) {
        return named(CapacityState::NearLimit, nearest);
    }
    if let Some(without_limit) = read.iter().find(|detail| detail.percent.is_none()) {
        return named(CapacityState::NearLimit, without_limit);
    }
    match fullest_valkey(&read) {
        Some(fullest) if !is_any_unread => named(CapacityState::Healthy, fullest),
        _ => base,
    }
}

/// The background jobs (`evaluateQueues`): near the limit while a queue's
/// oldest job has waited past that queue's own limit, naming the queue
/// furthest past it - one waited an hour first - else the queue whose
/// oldest job waited longest. One that could not be read leaves the check
/// Unknown unless another is behind. While a telemetry writer turns inserts
/// away, a Telemetry queue that waits is theirs to fix, not the workers'.
pub fn evaluate_queues(
    readings: &[QueueReading],
    is_telemetry_writer_shedding: bool,
    was_near_limit: bool,
) -> CapacityResult {
    let base = CapacityResult::unknown(CapacityCheck::QueueBacklog, CapacitySetting::Workers);
    let is_critical = |detail: &QueueDetail| detail.oldest_waiting_ms >= QUEUE_BACKLOG_CRITICAL_MS;
    let mut oldest: Option<QueueDetail> = None;
    let mut furthest: Option<QueueDetail> = None;
    let mut is_any_unread = readings.is_empty();
    for reading in readings {
        let Some(waited) = is_finite(reading.oldest_waiting_ms).filter(|waited| *waited >= 0.0)
        else {
            is_any_unread = true;
            continue;
        };
        let detail = QueueDetail {
            queue: reading.queue.clone(),
            oldest_waiting_ms: waited,
        };
        if oldest
            .as_ref()
            .is_none_or(|oldest| detail.oldest_waiting_ms > oldest.oldest_waiting_ms)
        {
            oldest = Some(detail.clone());
        }
        let is_further = match furthest.as_ref() {
            None => true,
            Some(current) if is_critical(&detail) != is_critical(current) => is_critical(&detail),
            Some(current) => {
                queue_wait_share_of_limit(&detail.queue, detail.oldest_waiting_ms)
                    > queue_wait_share_of_limit(&current.queue, current.oldest_waiting_ms)
            }
        };
        if is_queue_wait_near_limit(&detail.queue, detail.oldest_waiting_ms, was_near_limit)
            && is_further
        {
            furthest = Some(detail);
        }
    }
    let is_near_limit = furthest.is_some();
    let Some(named) = furthest.or(oldest) else {
        return base;
    };
    if !is_near_limit && is_any_unread {
        return base;
    }
    let setting = if is_telemetry_writer_shedding && named.queue == TELEMETRY_QUEUE {
        CapacitySetting::TelemetryWriters
    } else {
        CapacitySetting::Workers
    };
    CapacityResult {
        state: if is_near_limit {
            CapacityState::NearLimit
        } else {
            CapacityState::Healthy
        },
        queue: Some(named),
        setting,
        ..base
    }
}

/// PostgreSQL's connections in use, against what OneUptime's role can open
/// (`evaluatePostgres`). When OneUptime reaches PostgreSQL through PgBouncer,
/// callers judge [`evaluate_pgbouncer`] instead.
pub fn evaluate_postgres(reading: Option<PostgresReading>, was_near_limit: bool) -> CapacityResult {
    let base = CapacityResult::unknown(
        CapacityCheck::PostgresConnections,
        CapacitySetting::PgBouncer,
    );
    let Some(reading) = reading.filter(|reading| {
        reading.in_use.is_finite()
            && reading.max.is_finite()
            && reading.in_use >= 0.0
            && reading.max > 0.0
    }) else {
        return base;
    };
    let percent = reading.in_use / reading.max * 100.0;
    CapacityResult {
        state: if is_percent_near_limit(
            percent,
            was_near_limit,
            POSTGRES_CONNECTIONS_NEAR_LIMIT_PERCENT,
            POSTGRES_CONNECTIONS_HEALTHY_BELOW_PERCENT,
        ) {
            CapacityState::NearLimit
        } else {
            CapacityState::Healthy
        },
        postgres: Some(PostgresDetail {
            in_use: reading.in_use,
            max: reading.max,
            percent,
        }),
        ..base
    }
}

/// PostgreSQL's connections behind PgBouncer (`evaluatePgBouncer`, `#12913`):
/// judged by the clients waiting in its pool and how long they wait, never by
/// PostgreSQL's own count, which stops where the pool holds it. A pool that is
/// full with no client waiting is healthy; unreadable PgBouncer stays Unknown.
pub fn evaluate_pgbouncer(
    reading: Option<&PgBouncerReading>,
    was_near_limit: bool,
) -> CapacityResult {
    let base = CapacityResult::unknown(
        CapacityCheck::PostgresConnections,
        CapacitySetting::PgBouncerPools,
    );
    let Some(reading) = reading else {
        return base;
    };
    if reading.clients_waiting.is_empty()
        || !reading.max_wait_ms.is_finite()
        || reading.max_wait_ms < 0.0
    {
        return base;
    }
    let clean_count = |value: Option<f64>| value.filter(|count| count.is_finite() && *count >= 0.0);
    let pgbouncer = PgBouncerReading {
        clients_waiting: reading
            .clients_waiting
            .iter()
            .map(|count| {
                if count.is_finite() && *count >= 0.0 {
                    *count
                } else {
                    0.0
                }
            })
            .collect(),
        max_wait_ms: reading.max_wait_ms,
        server_connections: clean_count(reading.server_connections),
        pool_size: clean_count(reading.pool_size),
    };
    CapacityResult {
        state: if is_pgbouncer_near_limit(&pgbouncer, was_near_limit) {
            CapacityState::NearLimit
        } else {
            CapacityState::Healthy
        },
        pgbouncer: Some(pgbouncer),
        ..base
    }
}

/// The setting that grows PostgreSQL's volume, by where it is
/// (`getPostgresDiskSetting`).
pub fn postgres_disk_setting(source: Option<PostgresVolumeSource>) -> CapacitySetting {
    match source {
        Some(PostgresVolumeSource::Chart) => CapacitySetting::PostgresDiskChart,
        Some(PostgresVolumeSource::Cnpg) => CapacitySetting::PostgresDiskCnpg,
        _ => CapacitySetting::PostgresDiskExternal,
    }
}

/// PostgreSQL's disk (`evaluatePostgresDisk`): nothing to measure where the
/// install does not tell the size of its volume; Unknown while its
/// databases could not be read.
pub fn evaluate_postgres_disk(
    reading: Option<PostgresDiskReading>,
    was_near_limit: bool,
) -> CapacityResult {
    let base = CapacityResult::unknown(
        CapacityCheck::PostgresDisk,
        postgres_disk_setting(reading.and_then(|reading| reading.source)),
    );
    let Some(reading) = reading else {
        return base;
    };
    let Some(total) = reading.total_bytes else {
        return CapacityResult {
            is_not_applicable: true,
            ..base
        };
    };
    let Some(used) = is_finite(reading.used_bytes).filter(|used| *used >= 0.0) else {
        return base;
    };
    if !total.is_finite() || total <= 0.0 {
        return base;
    }
    let used = used.min(total);
    let percent = used / total * 100.0;
    CapacityResult {
        state: if is_percent_near_limit(
            percent,
            was_near_limit,
            POSTGRES_DISK_NEAR_LIMIT_PERCENT,
            POSTGRES_DISK_HEALTHY_BELOW_PERCENT,
        ) {
            CapacityState::NearLimit
        } else {
            CapacityState::Healthy
        },
        postgres_disk: Some(PostgresDiskDetail {
            used_bytes: used,
            total_bytes: total,
            percent,
        }),
        ..base
    }
}

/// The share of ClickHouse's disk it is near its limit from: the ClickHouse
/// page's threshold, when it is a share a person could set
/// (`getClickhouseDiskNearLimitPercent`).
pub fn clickhouse_disk_near_limit_percent(settings: Option<ClickhouseDiskSettings>) -> f64 {
    settings
        .map(|settings| settings.near_limit_percent)
        .filter(|percent| percent.is_finite() && (1.0..=100.0).contains(percent))
        .unwrap_or(CLICKHOUSE_DISK_NEAR_LIMIT_PERCENT)
}

/// Healthy again five points under where it got near, at least 1%
/// (`getHealthyBelowPercent`).
pub fn clickhouse_disk_healthy_below_percent(near_limit_percent: f64) -> f64 {
    (near_limit_percent - CLICKHOUSE_DISK_HEALTHY_GAP_PERCENT).max(1.0)
}

/// Critical from 90%, or from the threshold when a master admin set it
/// higher (`getCriticalPercent`).
pub fn clickhouse_disk_critical_percent(near_limit_percent: f64) -> f64 {
    CLICKHOUSE_DISK_CRITICAL_PERCENT.max(near_limit_percent)
}

/// The setting that gives ClickHouse's disk room, on this kind of install
/// (`getClickhouseDiskSetting`).
pub fn clickhouse_disk_setting(install_kind: Option<InstallKind>) -> CapacitySetting {
    match install_kind {
        Some(InstallKind::Kubernetes) => CapacitySetting::ClickhouseDiskKubernetes,
        Some(InstallKind::DockerCompose) => CapacitySetting::ClickhouseDiskDockerCompose,
        _ => CapacitySetting::ClickhouseDisk,
    }
}

/// The days until a forecast's limit: 0 when there already, none when it
/// does not run out or cannot be told (`getInstanceCapacityForecastDays`).
pub fn forecast_days(forecast: Option<&CapacityForecast>) -> Option<f64> {
    match forecast?.growth {
        Growth::Full => Some(0.0),
        Growth::Days(days) => Some(days),
        Growth::NotGrowing | Growth::NotEnoughHistory => None,
    }
}

/// How near one ClickHouse disk is to its limit: 2 critical, 1 near it, 0
/// healthy - by how full it is, with its hysteresis, and by when it fills
/// (`getClickhouseDiskLevel`).
fn clickhouse_disk_level(
    disk: &ClickhouseDiskDetail,
    near_limit_percent: f64,
    was_near_limit: bool,
) -> u8 {
    let days = forecast_days(disk.forecast.as_ref());
    if disk.percent >= clickhouse_disk_critical_percent(near_limit_percent)
        || days.is_some_and(|days| days < CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS)
    {
        return 2;
    }
    let is_near_by_share = is_percent_near_limit(
        disk.percent,
        was_near_limit,
        near_limit_percent,
        clickhouse_disk_healthy_below_percent(near_limit_percent),
    );
    let is_near_by_forecast = days.is_some_and(|days| {
        days < if was_near_limit {
            CLICKHOUSE_DISK_FORECAST_HEALTHY_FROM_DAYS
        } else {
            CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS
        }
    });
    u8::from(is_near_by_share || is_near_by_forecast)
}

/// ClickHouse's disk, judged on the replicas that answered. One near its limit is told whatever the
/// others have; that all of them have room is unknown until every replica answered.
pub fn evaluate_clickhouse_disks(
    disks: Option<&ClickhouseDisks>,
    settings: Option<ClickhouseDiskSettings>,
    install_kind: Option<InstallKind>,
    was_near_limit: bool,
) -> CapacityResult {
    let judge = |readings: Option<&[ClickhouseDiskReading]>| {
        evaluate_clickhouse_disk(readings, settings, install_kind, was_near_limit)
    };
    let judged = judge(disks.map(|disks| disks.readings.as_slice()));
    let is_partial = disks.is_some_and(|disks| disks.is_partial);
    if is_partial && judged.state == CapacityState::Healthy {
        return judge(None);
    }
    judged
}

/// ClickHouse's disk (`evaluateClickhouseDisk`): every writable local disk
/// of every shard and replica, since one full disk stops the inserts its
/// replica takes. Disks that could not be read leave the check Unknown, and
/// so does a ClickHouse that answered with none. The result names the disk
/// nearest its limit - critical first, then near it, then the fullest.
pub fn evaluate_clickhouse_disk(
    readings: Option<&[ClickhouseDiskReading]>,
    settings: Option<ClickhouseDiskSettings>,
    install_kind: Option<InstallKind>,
    was_near_limit: bool,
) -> CapacityResult {
    let near_limit_percent = clickhouse_disk_near_limit_percent(settings);
    let base = CapacityResult {
        near_limit_percent: Some(near_limit_percent),
        ..CapacityResult::unknown(
            CapacityCheck::ClickhouseDisk,
            clickhouse_disk_setting(install_kind),
        )
    };
    let mut named: Option<(ClickhouseDiskDetail, u8)> = None;
    for reading in readings.unwrap_or_default() {
        if !reading.used_bytes.is_finite()
            || !reading.total_bytes.is_finite()
            || reading.used_bytes < 0.0
            || reading.total_bytes <= 0.0
        {
            continue;
        }
        let used = reading.used_bytes.min(reading.total_bytes);
        let disk = ClickhouseDiskDetail {
            host: reading.host.clone(),
            disk_name: reading.disk_name.clone(),
            used_bytes: used,
            total_bytes: reading.total_bytes,
            percent: used / reading.total_bytes * 100.0,
            forecast: reading.forecast.clone(),
        };
        let level = clickhouse_disk_level(&disk, near_limit_percent, was_near_limit);
        let is_nearer = named.as_ref().is_none_or(|(current, current_level)| {
            level > *current_level || (level == *current_level && disk.percent > current.percent)
        });
        if is_nearer {
            named = Some((disk, level));
        }
    }
    let Some((disk, level)) = named else {
        return base;
    };
    CapacityResult {
        state: if level > 0 {
            CapacityState::NearLimit
        } else {
            CapacityState::Healthy
        },
        forecast: disk.forecast.clone(),
        clickhouse_disk: Some(disk),
        ..base
    }
}

/// Whether one global probe is near its limit (`isProbeNearLimit`).
fn is_probe_near_limit(probe: &ProbeDetail, was_near_limit: bool) -> bool {
    if probe.monitors <= 0.0 {
        return false;
    }
    if was_near_limit {
        return probe.percent >= PROBE_BACKLOG_HEALTHY_BELOW_PERCENT;
    }
    probe.percent >= PROBE_BACKLOG_NEAR_LIMIT_PERCENT
        && probe.late >= PROBE_BACKLOG_NEAR_LIMIT_MIN_LATE_MONITORS
}

/// The connected global probes: the one furthest behind (`evaluateProbes`).
/// None connected is Unknown, and on a server with no global probe at all
/// nothing is left to measure.
pub fn evaluate_probes(
    readings: Option<&[ProbeReading]>,
    has_global_probes: Option<bool>,
    was_near_limit: bool,
) -> CapacityResult {
    let base = CapacityResult::unknown(CapacityCheck::ProbeBacklog, CapacitySetting::ProbeCapacity);
    let Some(readings) = readings else {
        return base;
    };
    if readings.is_empty() {
        return CapacityResult {
            connected_probes: Some(0),
            is_not_applicable: has_global_probes == Some(false),
            ..base
        };
    }
    let probes: Vec<ProbeDetail> = readings
        .iter()
        .filter(|reading| {
            reading.monitors.is_finite()
                && reading.late.is_finite()
                && reading.monitors > 0.0
                && reading.late >= 0.0
        })
        .map(|reading| {
            let late = reading.late.min(reading.monitors);
            ProbeDetail {
                probe_id: reading.probe_id.clone(),
                probe_name: reading.probe_name.clone(),
                monitors: reading.monitors,
                late,
                percent: late / reading.monitors * 100.0,
            }
        })
        .collect();
    let connected = CapacityResult {
        connected_probes: Some(readings.len()),
        ..base
    };
    // Connected probes that check no monitor have nothing to be late on.
    let Some(first) = probes.first() else {
        return CapacityResult {
            state: CapacityState::Healthy,
            ..connected
        };
    };
    let mut furthest = first;
    for probe in &probes[1..] {
        let is_further = if probe.percent != furthest.percent {
            probe.percent > furthest.percent
        } else {
            probe.late > furthest.late
        };
        if is_further {
            furthest = probe;
        }
    }
    let near: Vec<&ProbeDetail> = probes
        .iter()
        .filter(|probe| is_probe_near_limit(probe, was_near_limit))
        .collect();
    if near.is_empty() {
        return CapacityResult {
            state: CapacityState::Healthy,
            probe: Some(furthest.clone()),
            ..connected
        };
    }
    // The probe near its limit, furthest behind first.
    let named = if near.iter().any(|probe| std::ptr::eq(*probe, furthest)) {
        furthest
    } else {
        let mut worst = near[0];
        for probe in &near[1..] {
            if probe.percent > worst.percent {
                worst = probe;
            }
        }
        worst
    };
    CapacityResult {
        state: CapacityState::NearLimit,
        probe: Some(named.clone()),
        ..connected
    }
}

// ============================================================================
// When each limit runs out
// ============================================================================

/// The days from `current` to `capacity` at `per_day` (`getGrowthForecastAtRate`).
pub fn growth_at_rate(current: f64, capacity: Option<f64>, per_day: Option<f64>) -> Growth {
    let Some(capacity) = capacity.filter(|capacity| !capacity.is_nan() && *capacity > 0.0) else {
        return Growth::NotEnoughHistory;
    };
    if !current.is_finite() {
        return Growth::NotEnoughHistory;
    }
    if current >= capacity {
        return Growth::Full;
    }
    let Some(per_day) = per_day.filter(|per_day| per_day.is_finite()) else {
        return Growth::NotEnoughHistory;
    };
    if per_day <= 0.0 {
        return Growth::NotGrowing;
    }
    let days = (capacity - current) / per_day;
    if days > GROWTH_FORECAST_MAXIMUM_DAYS {
        Growth::NotGrowing
    } else {
        Growth::Days(days)
    }
}

/// How much a value changes from one day to the next (`getMedianDailyChange`):
/// each day (UTC) read as its last sample over the `days` before `now_ms`,
/// and the median of the changes between days that follow one another;
/// none for fewer than `minimum_changes` of them.
pub fn median_daily_change(
    samples: &[(i64, f64)],
    now_ms: i64,
    days: f64,
    minimum_changes: usize,
) -> Option<f64> {
    let from = now_ms as f64 - days * DAY_MS;
    let mut sorted: Vec<(i64, f64)> = samples
        .iter()
        .copied()
        .filter(|(_, value)| value.is_finite())
        .collect();
    sorted.sort_by_key(|(time, _)| *time);
    let mut last_of_day: std::collections::BTreeMap<i64, f64> = std::collections::BTreeMap::new();
    for (time, value) in sorted {
        if (time as f64) < from || time > now_ms {
            continue;
        }
        last_of_day.insert(time.div_euclid(DAY_MS as i64), value);
    }
    let days: Vec<(i64, f64)> = last_of_day.into_iter().collect();
    let mut changes: Vec<f64> = days
        .windows(2)
        .filter(|pair| pair[1].0 - pair[0].0 == 1)
        .map(|pair| pair[1].1 - pair[0].1)
        .collect();
    if changes.is_empty() || changes.len() < minimum_changes {
        return None;
    }
    changes.sort_by(f64::total_cmp);
    let middle = changes.len() / 2;
    Some(if changes.len() % 2 == 1 {
        changes[middle]
    } else {
        (changes[middle - 1] + changes[middle]) / 2.0
    })
}

fn iso_millis(ms: i64) -> Option<String> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// A growth forecast with what it was read from, and when it runs out
/// (`toInstanceCapacityForecast`).
pub fn to_forecast(
    growth: Growth,
    per_day: Option<f64>,
    basis: Option<ForecastBasis>,
    now: DateTime<Utc>,
) -> CapacityForecast {
    to_forecast_with_settles_at(growth, per_day, basis, now, None)
}

/// [`to_forecast`] with an optional ClickHouse partition `settlesAt` value.
pub fn to_forecast_with_settles_at(
    growth: Growth,
    per_day: Option<f64>,
    basis: Option<ForecastBasis>,
    now: DateTime<Utc>,
    settles_at: Option<Option<f64>>,
) -> CapacityForecast {
    let full_at = match growth {
        Growth::Days(days) => iso_millis(now.timestamp_millis() + (days * DAY_MS).round() as i64),
        _ => None,
    };
    CapacityForecast {
        growth,
        per_day,
        basis,
        full_at,
        settles_at,
    }
}

/// A limit's forecast from its trend (`getInstanceCapacitySampleForecast`):
/// the median of its daily changes over the last two weeks, from what is
/// used now to its limit.
pub fn sample_forecast(
    trend: &[TrendPoint],
    current: f64,
    limit: Option<f64>,
    now: DateTime<Utc>,
) -> CapacityForecast {
    let samples: Vec<(i64, f64)> = trend
        .iter()
        .map(|point| (point.time, point.value))
        .collect();
    let per_day = median_daily_change(
        &samples,
        now.timestamp_millis(),
        FORECAST_DAYS,
        FORECAST_MINIMUM_CHANGES,
    );
    to_forecast(
        growth_at_rate(current, limit, per_day),
        per_day,
        per_day.map(|_| ForecastBasis::Samples),
        now,
    )
}

/// A result with the last 30 days of what it describes, and when that
/// reaches its limit at the growth they show (`withInstanceCapacityOutlook`).
/// ClickHouse's disk keeps the forecast it was judged by; a limit there is
/// none of, as a Valkey with no maxmemory, has a trend and no forecast. A
/// result that describes nothing, as an Unknown one, is as it was.
pub fn with_outlook(
    result: CapacityResult,
    trends: &HashMap<String, Vec<TrendPoint>>,
    now: DateTime<Utc>,
) -> CapacityResult {
    let (Some(scope), Some((current, limit))) = (result.scope(), result.current_value()) else {
        return result;
    };
    let trend = trends
        .get(&series_key(result.check.as_str(), &scope))
        .cloned()
        .unwrap_or_default();
    let forecast = result
        .forecast
        .clone()
        .or_else(|| limit.map(|limit| sample_forecast(&trend, current, Some(limit), now)));
    CapacityResult {
        forecast,
        trend: Some(trend),
        ..result
    }
}

/// The answer (`getInstanceCapacityAnswer`): each check judged from `facts`
/// with its notification's hysteresis, with its outlook from the samples.
pub fn answer(
    facts: &CapacityFacts,
    before: &NearLimitBefore,
    trends: &HashMap<String, Vec<TrendPoint>>,
    now: DateTime<Utc>,
) -> CapacityAnswer {
    CapacityAnswer {
        results: evaluate(facts, before)
            .into_iter()
            .map(|result| with_outlook(result, trends, now))
            .collect(),
        checked_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MINUTE: f64 = 60.0 * 1000.0;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    /// Every part read, and each healthy (Node's test `facts()`).
    fn facts() -> CapacityFacts {
        CapacityFacts {
            is_without_valkey: false,
            valkey: vec![ValkeyReading {
                instance: CapacityValkey::Valkey,
                used_bytes: Some(30.0),
                max_bytes: Some(100.0),
            }],
            queues: vec![QueueReading {
                queue: "Worker".to_string(),
                oldest_waiting_ms: Some(0.0),
            }],
            postgres: Some(PostgresReading {
                in_use: 10.0,
                max: 100.0,
            }),
            pgbouncer: None,
            postgres_disk: Some(PostgresDiskReading {
                total_bytes: Some(100.0 * GB),
                used_bytes: Some(20.0 * GB),
                source: Some(PostgresVolumeSource::Chart),
            }),
            clickhouse_disks: Some(ClickhouseDisks {
                readings: vec![disk("clickhouse-0", "default", 40.0)],
                is_partial: false,
            }),
            clickhouse_disk_settings: None,
            probes: Some(vec![probe(0.0, 50.0, "Probe EU")]),
            has_global_probes: Some(true),
            is_telemetry_writer_shedding: false,
            valkey_refuse_percent: 85.0,
            install_kind: None,
            queue_jobs_run_by: None,
            critical_worker_queues: Vec::new(),
        }
    }

    fn disk(host: &str, name: &str, percent: f64) -> ClickhouseDiskReading {
        ClickhouseDiskReading {
            host: host.to_string(),
            disk_name: name.to_string(),
            used_bytes: percent * GB,
            total_bytes: 100.0 * GB,
            forecast: None,
        }
    }

    fn probe(late: f64, monitors: f64, name: &str) -> ProbeReading {
        ProbeReading {
            probe_id: format!("id-{name}"),
            probe_name: name.to_string(),
            monitors,
            late,
        }
    }

    fn valkey(instance: CapacityValkey, used: Option<f64>, max: Option<f64>) -> ValkeyReading {
        ValkeyReading {
            instance,
            used_bytes: used,
            max_bytes: max,
        }
    }

    fn queue(name: &str, waited: Option<f64>) -> QueueReading {
        QueueReading {
            queue: name.to_string(),
            oldest_waiting_ms: waited,
        }
    }

    fn clickhouse_disk_at(percent: f64, was: bool, threshold: Option<f64>) -> CapacityResult {
        evaluate_clickhouse_disk(
            Some(&[disk("clickhouse-0", "default", percent)]),
            threshold.map(|near_limit_percent| ClickhouseDiskSettings {
                is_notification_on: true,
                near_limit_percent,
            }),
            None,
            was,
        )
    }

    #[test]
    fn the_six_checks_come_in_the_pages_order_each_with_its_own_setting() {
        let results = evaluate(&facts(), &NearLimitBefore::new());
        assert_eq!(
            results
                .iter()
                .map(|result| (result.check, result.state, result.setting))
                .collect::<Vec<_>>(),
            vec![
                (
                    CapacityCheck::ValkeyMemory,
                    CapacityState::Healthy,
                    CapacitySetting::ValkeyMemory
                ),
                (
                    CapacityCheck::QueueBacklog,
                    CapacityState::Healthy,
                    CapacitySetting::Workers
                ),
                (
                    CapacityCheck::PostgresConnections,
                    CapacityState::Healthy,
                    CapacitySetting::PgBouncer
                ),
                (
                    CapacityCheck::PostgresDisk,
                    CapacityState::Healthy,
                    CapacitySetting::PostgresDiskChart
                ),
                (
                    CapacityCheck::ClickhouseDisk,
                    CapacityState::Healthy,
                    CapacitySetting::ClickhouseDisk
                ),
                (
                    CapacityCheck::ProbeBacklog,
                    CapacityState::Healthy,
                    CapacitySetting::ProbeCapacity
                ),
            ]
        );
    }

    #[test]
    fn each_check_reads_its_own_history() {
        let mut facts = facts();
        facts.valkey = vec![valkey(CapacityValkey::Valkey, Some(65.0), Some(100.0))];
        facts.postgres = Some(PostgresReading {
            in_use: 75.0,
            max: 100.0,
        });
        let before = NearLimitBefore::from([(CapacityCheck::ValkeyMemory, true)]);
        let results = evaluate(&facts, &before);
        // Valkey at 65% stays near (it was); PostgreSQL at 75% never got there.
        assert_eq!(results[0].state, CapacityState::NearLimit);
        assert_eq!(results[2].state, CapacityState::Healthy);
    }

    #[test]
    fn clickhouse_disks_are_near_their_limit_from_the_pages_threshold() {
        for (percent, was, state) in [
            (79.0, false, CapacityState::Healthy),
            (80.0, false, CapacityState::NearLimit),
            (81.0, false, CapacityState::NearLimit),
            (76.0, true, CapacityState::NearLimit),
            (75.0, true, CapacityState::NearLimit),
            (74.9, true, CapacityState::Healthy),
        ] {
            assert_eq!(
                clickhouse_disk_at(percent, was, None).state,
                state,
                "{percent} {was}"
            );
        }
        assert_eq!(
            clickhouse_disk_at(70.0, false, Some(70.0)).state,
            CapacityState::NearLimit
        );
        assert_eq!(
            clickhouse_disk_at(66.0, true, Some(70.0)).state,
            CapacityState::NearLimit
        );
        assert_eq!(
            clickhouse_disk_at(64.0, true, Some(70.0)).state,
            CapacityState::Healthy
        );
        assert_eq!(
            clickhouse_disk_at(85.0, false, Some(90.0)).state,
            CapacityState::Healthy
        );
        for threshold in [0.0, 101.0, f64::NAN, -5.0] {
            assert_eq!(
                clickhouse_disk_at(80.0, false, Some(threshold)).near_limit_percent,
                Some(80.0)
            );
        }
    }

    #[test]
    fn the_fullest_clickhouse_disk_of_every_replica_is_judged_and_none_read_is_unknown() {
        let result = evaluate_clickhouse_disk(
            Some(&[
                disk("chi-0-0", "default", 40.0),
                disk("chi-0-1", "default", 86.0),
                disk("chi-1-0", "hot", 60.0),
            ]),
            None,
            None,
            false,
        );
        assert_eq!(result.state, CapacityState::NearLimit);
        assert_eq!(
            result.clickhouse_disk,
            Some(ClickhouseDiskDetail {
                host: "chi-0-1".to_string(),
                disk_name: "default".to_string(),
                used_bytes: 86.0 * GB,
                total_bytes: 100.0 * GB,
                percent: 86.0,
                forecast: None,
            })
        );
        for readings in [None, Some(&[][..])] {
            let result = evaluate_clickhouse_disk(readings, None, None, true);
            assert_eq!(result.state, CapacityState::Unknown);
            assert!(!result.is_not_applicable);
        }
        // While a replica is away, a disk near its limit is told, and no all-clear.
        for (percent, is_partial, state) in [
            (40.0, false, CapacityState::Healthy),
            (40.0, true, CapacityState::Unknown),
            (86.0, true, CapacityState::NearLimit),
        ] {
            let disks = ClickhouseDisks {
                readings: vec![disk("chi-0-0", "default", percent)],
                is_partial,
            };
            let result = evaluate_clickhouse_disks(Some(&disks), None, None, true);
            assert_eq!(result.state, state);
            let is_told = state != CapacityState::Unknown;
            assert_eq!(result.clickhouse_disk.is_some(), is_told);
        }
        let garbled = [
            ClickhouseDiskReading {
                total_bytes: 0.0,
                ..disk("a", "d", 10.0)
            },
            ClickhouseDiskReading {
                used_bytes: f64::NAN,
                ..disk("b", "d", 10.0)
            },
        ];
        assert_eq!(
            evaluate_clickhouse_disk(Some(&garbled), None, None, false).state,
            CapacityState::Unknown
        );
        // The setting, by how the server was installed.
        let setting = |kind: Option<InstallKind>| {
            evaluate_clickhouse_disk(Some(&[disk("c", "default", 85.0)]), None, kind, false).setting
        };
        assert_eq!(
            setting(Some(InstallKind::Kubernetes)),
            CapacitySetting::ClickhouseDiskKubernetes
        );
        assert_eq!(
            setting(Some(InstallKind::DockerCompose)),
            CapacitySetting::ClickhouseDiskDockerCompose
        );
        assert_eq!(
            setting(Some(InstallKind::Unknown)),
            CapacitySetting::ClickhouseDisk
        );
        assert_eq!(setting(None), CapacitySetting::ClickhouseDisk);
    }

    #[test]
    fn a_clickhouse_disk_forecast_to_fill_within_two_weeks_is_near_its_limit() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        let forecast = |days: f64| {
            to_forecast(
                Growth::Days(days),
                Some(GB),
                Some(ForecastBasis::Partitions),
                now,
            )
        };
        let soon = ClickhouseDiskReading {
            forecast: Some(forecast(10.0)),
            ..disk("c", "default", 40.0)
        };
        let result =
            evaluate_clickhouse_disk(Some(&[disk("b", "default", 70.0), soon]), None, None, false);
        // The disk that fills sooner is named, though another is fuller.
        assert_eq!(result.state, CapacityState::NearLimit);
        assert_eq!(
            result
                .clickhouse_disk
                .as_ref()
                .map(|disk| disk.host.as_str()),
            Some("c")
        );
        assert_eq!(forecast_days(result.forecast.as_ref()), Some(10.0));
        // Healthy again by its forecast only from three weeks.
        let later = ClickhouseDiskReading {
            forecast: Some(forecast(18.0)),
            ..disk("c", "default", 40.0)
        };
        assert_eq!(
            evaluate_clickhouse_disk(Some(std::slice::from_ref(&later)), None, None, true).state,
            CapacityState::NearLimit
        );
        assert_eq!(
            evaluate_clickhouse_disk(Some(&[later]), None, None, false).state,
            CapacityState::Healthy
        );
        Ok(())
    }

    #[test]
    fn valkey_near_its_limit_unread_or_with_no_maxmemory() {
        for (used, was, state) in [
            (69.0, false, CapacityState::Healthy),
            (70.0, false, CapacityState::NearLimit),
            (61.0, true, CapacityState::NearLimit),
            (59.0, true, CapacityState::Healthy),
        ] {
            let result = evaluate_valkey(
                &[valkey(CapacityValkey::Valkey, Some(used), Some(100.0))],
                85.0,
                was,
            );
            assert_eq!(result.state, state, "{used} {was}");
        }
        // No maxmemory: it grows until its server runs out.
        let unlimited = evaluate_valkey(
            &[valkey(CapacityValkey::Valkey, Some(5.0 * GB), Some(0.0))],
            85.0,
            false,
        );
        assert_eq!(unlimited.state, CapacityState::NearLimit);
        assert_eq!(
            unlimited.valkey.as_ref().and_then(|detail| detail.percent),
            None
        );
        // No ingest line where there is no maxmemory.
        assert_eq!(unlimited.refuse_percent, Some(0.0));
        // Unread: Unknown, never healthy.
        let unread = evaluate_valkey(&[valkey(CapacityValkey::Valkey, None, None)], 85.0, false);
        assert_eq!(unread.state, CapacityState::Unknown);
        assert_eq!(unread.valkey, None);
        assert_eq!(
            evaluate_valkey(&[], 85.0, false).state,
            CapacityState::Unknown
        );
        // One unread and the other fine is Unknown; one unread and the other near is near.
        let fine = valkey(CapacityValkey::Valkey, Some(30.0), Some(100.0));
        let near = valkey(CapacityValkey::Valkey, Some(75.0), Some(100.0));
        let lost = valkey(CapacityValkey::QueueValkey, None, None);
        assert_eq!(
            evaluate_valkey(&[fine, lost.clone()], 85.0, false).state,
            CapacityState::Unknown
        );
        assert_eq!(
            evaluate_valkey(&[near, lost], 85.0, false).state,
            CapacityState::NearLimit
        );
    }

    #[test]
    fn a_server_without_a_valkey_has_none_to_measure() {
        let mut facts = facts();
        facts.is_without_valkey = true;
        facts.valkey = Vec::new();
        // Even one that was near its limit, before the server ran without it.
        let before = NearLimitBefore::from([(CapacityCheck::ValkeyMemory, true)]);
        let result = &evaluate(&facts, &before)[0];
        assert_eq!(result.check, CapacityCheck::ValkeyMemory);
        assert_eq!(result.state, CapacityState::Unknown);
        assert!(result.is_not_applicable);
        assert_eq!(result.valkey, None);
    }

    #[test]
    fn ingest_refuses_telemetry_on_the_queues_valkey_alone() {
        // With the queues' Valkey apart, the one ingest refuses on is named first.
        let refusing = evaluate_valkey(
            &[
                valkey(CapacityValkey::Valkey, Some(95.0), Some(100.0)),
                valkey(CapacityValkey::QueueValkey, Some(88.0), Some(100.0)),
            ],
            85.0,
            false,
        );
        assert_eq!(
            refusing.valkey.as_ref().map(|detail| detail.instance),
            Some(CapacityValkey::QueueValkey)
        );
        assert_eq!(refusing.refuse_percent, Some(85.0));
        // Below the line, the fullest; the other Valkey carries no ingest line.
        let fullest = evaluate_valkey(
            &[
                valkey(CapacityValkey::Valkey, Some(95.0), Some(100.0)),
                valkey(CapacityValkey::QueueValkey, Some(72.0), Some(100.0)),
            ],
            85.0,
            false,
        );
        assert_eq!(
            fullest.valkey.as_ref().map(|detail| detail.instance),
            Some(CapacityValkey::Valkey)
        );
        assert_eq!(fullest.refuse_percent, Some(0.0));
        // Shedding off.
        assert_eq!(
            evaluate_valkey(
                &[valkey(CapacityValkey::Valkey, Some(30.0), Some(100.0))],
                0.0,
                false
            )
            .refuse_percent,
            Some(0.0)
        );
    }

    #[test]
    fn background_jobs_name_the_queue_furthest_past_its_own_limit() {
        // 3 minutes is past paging's 2, not the default queue's 10.
        let past = evaluate_queues(
            &[
                queue("Worker", Some(9.0 * MINUTE)),
                queue("WorkerCritical", Some(3.0 * MINUTE)),
            ],
            false,
            false,
        );
        assert_eq!(past.state, CapacityState::NearLimit);
        assert_eq!(
            past.queue.as_ref().map(|queue| queue.queue.as_str()),
            Some("WorkerCritical")
        );
        // A queue waited an hour comes first, whatever the share.
        let critical = evaluate_queues(
            &[
                queue("WorkerCritical", Some(50.0 * MINUTE)),
                queue("Worker", Some(61.0 * MINUTE)),
            ],
            false,
            false,
        );
        assert_eq!(
            critical.queue.as_ref().map(|queue| queue.queue.as_str()),
            Some("Worker")
        );
        // None past its limit: the one waited longest, healthy.
        let healthy = evaluate_queues(
            &[
                queue("Worker", Some(MINUTE)),
                queue("Telemetry", Some(5.0 * MINUTE)),
            ],
            false,
            false,
        );
        assert_eq!(healthy.state, CapacityState::Healthy);
        assert_eq!(
            healthy.queue.as_ref().map(|queue| queue.queue.as_str()),
            Some("Telemetry")
        );
        // Once near, until it waits under the healthy line.
        assert_eq!(
            evaluate_queues(&[queue("Worker", Some(3.0 * MINUTE))], false, true).state,
            CapacityState::NearLimit
        );
        assert_eq!(
            evaluate_queues(&[queue("Worker", Some(MINUTE))], false, true).state,
            CapacityState::Healthy
        );
    }

    #[test]
    fn an_unread_queue_is_unknown_unless_another_is_behind_and_telemetry_is_the_writers_while_they_shed(
    ) {
        let unread = evaluate_queues(
            &[queue("Worker", Some(MINUTE)), queue("Telemetry", None)],
            false,
            false,
        );
        assert_eq!(unread.state, CapacityState::Unknown);
        assert_eq!(unread.queue, None);
        let behind = evaluate_queues(
            &[
                queue("Worker", Some(11.0 * MINUTE)),
                queue("Telemetry", None),
            ],
            false,
            false,
        );
        assert_eq!(behind.state, CapacityState::NearLimit);
        assert_eq!(
            evaluate_queues(&[], false, false).state,
            CapacityState::Unknown
        );
        let telemetry = |shedding: bool| {
            evaluate_queues(&[queue("Telemetry", Some(11.0 * MINUTE))], shedding, false).setting
        };
        assert_eq!(telemetry(true), CapacitySetting::TelemetryWriters);
        assert_eq!(telemetry(false), CapacitySetting::Workers);
    }

    #[test]
    fn postgres_connections_by_what_oneuptimes_role_can_open() {
        let at = |in_use: f64, was: bool| {
            evaluate_postgres(Some(PostgresReading { in_use, max: 100.0 }), was)
        };
        assert_eq!(at(79.0, false).state, CapacityState::Healthy);
        assert_eq!(at(80.0, false).state, CapacityState::NearLimit);
        assert_eq!(at(71.0, true).state, CapacityState::NearLimit);
        assert_eq!(at(69.0, true).state, CapacityState::Healthy);
        assert_eq!(
            at(80.0, false).postgres,
            Some(PostgresDetail {
                in_use: 80.0,
                max: 100.0,
                percent: 80.0
            })
        );
        assert_eq!(evaluate_postgres(None, false).state, CapacityState::Unknown);
        assert_eq!(
            evaluate_postgres(
                Some(PostgresReading {
                    in_use: 1.0,
                    max: 0.0
                }),
                false
            )
            .state,
            CapacityState::Unknown
        );
    }

    #[test]
    fn postgres_disk_by_the_volume_the_install_tells() {
        let at = |used: f64, was: bool| {
            evaluate_postgres_disk(
                Some(PostgresDiskReading {
                    total_bytes: Some(100.0),
                    used_bytes: Some(used),
                    source: Some(PostgresVolumeSource::Cnpg),
                }),
                was,
            )
        };
        assert_eq!(at(79.0, false).state, CapacityState::Healthy);
        assert_eq!(at(80.0, false).state, CapacityState::NearLimit);
        assert_eq!(at(76.0, true).state, CapacityState::NearLimit);
        assert_eq!(at(74.0, true).state, CapacityState::Healthy);
        assert_eq!(
            at(150.0, false).postgres_disk.map(|disk| disk.percent),
            Some(100.0)
        );
        assert_eq!(at(10.0, false).setting, CapacitySetting::PostgresDiskCnpg);
        // A size not told is nothing to measure; a read that failed is Unknown.
        let untold = evaluate_postgres_disk(
            Some(PostgresDiskReading {
                total_bytes: None,
                used_bytes: None,
                source: None,
            }),
            false,
        );
        assert!(untold.is_not_applicable);
        assert_eq!(untold.state, CapacityState::Unknown);
        assert_eq!(untold.setting, CapacitySetting::PostgresDiskExternal);
        let failed = evaluate_postgres_disk(None, true);
        assert!(!failed.is_not_applicable);
        assert_eq!(failed.state, CapacityState::Unknown);
    }

    #[test]
    fn global_probes_name_the_one_furthest_behind() {
        let evaluate = |readings: Option<&[ProbeReading]>, was: bool, has: Option<bool>| {
            evaluate_probes(readings, has, was)
        };
        let readings = [
            probe(5.0, 100.0, "Small"),
            probe(30.0, 100.0, "Probe EU"),
            probe(20.0, 100.0, "Probe US"),
        ];
        let result = evaluate(Some(&readings), false, Some(true));
        assert_eq!(result.state, CapacityState::NearLimit);
        assert_eq!(
            result.probe.as_ref().map(|probe| probe.probe_name.as_str()),
            Some("Probe EU")
        );
        assert_eq!(result.connected_probes, Some(3));
        // The probe near its limit, not a small one further behind.
        let small = [probe(5.0, 10.0, "Small"), probe(20.0, 150.0, "Probe EU")];
        let named = evaluate(Some(&small), false, Some(true));
        assert_eq!(named.state, CapacityState::NearLimit);
        assert_eq!(
            named.probe.as_ref().map(|probe| probe.probe_name.as_str()),
            Some("Probe EU")
        );
        // Unread: Unknown, held.
        assert_eq!(evaluate(None, true, None).state, CapacityState::Unknown);
        // None connected is Unknown; with no global probe at all, nothing to measure.
        let none = evaluate(Some(&[]), false, Some(true));
        assert_eq!(
            (none.state, none.is_not_applicable, none.connected_probes),
            (CapacityState::Unknown, false, Some(0))
        );
        assert!(evaluate(Some(&[]), false, Some(false)).is_not_applicable);
        // Connected probes with no monitor are healthy; a count past the monitors' is all of them.
        assert_eq!(
            evaluate(Some(&[probe(0.0, 0.0, "Idle")]), false, Some(true)).state,
            CapacityState::Healthy
        );
        let over = evaluate(Some(&[probe(30.0, 20.0, "Probe EU")]), false, Some(true));
        assert_eq!(
            over.probe.map(|probe| (probe.late, probe.percent)),
            Some((20.0, 100.0))
        );
    }

    #[test]
    fn the_install_and_who_runs_the_jobs_go_with_the_workers_setting() {
        let mut facts = facts();
        facts.install_kind = Some(InstallKind::DockerCompose);
        facts.queue_jobs_run_by = Some(QueueJobsRunBy::Workers);
        facts.queues = vec![queue("WorkerCritical", Some(5.0 * MINUTE))];
        let results = evaluate(&facts, &NearLimitBefore::new());
        assert!(results
            .iter()
            .all(|result| result.install_kind == Some(InstallKind::DockerCompose)));
        assert_eq!(results[1].queue_jobs_run_by, Some(QueueJobsRunBy::Workers));
        assert!(results
            .iter()
            .filter(|result| result.check != CapacityCheck::QueueBacklog)
            .all(|result| result.queue_jobs_run_by.is_none()));
        // A queue the install leaves to critical workers.
        facts.critical_worker_queues = vec!["WorkerCritical".to_string()];
        assert_eq!(
            evaluate(&facts, &NearLimitBefore::new())[1].queue_jobs_run_by,
            Some(QueueJobsRunBy::CriticalWorkers)
        );
    }

    #[test]
    fn growth_runs_from_now_to_the_limit_at_the_median_daily_change() -> TestResult {
        assert_eq!(
            growth_at_rate(50.0, Some(100.0), Some(10.0)),
            Growth::Days(5.0)
        );
        assert_eq!(growth_at_rate(100.0, Some(100.0), Some(10.0)), Growth::Full);
        assert_eq!(
            growth_at_rate(50.0, Some(100.0), Some(0.0)),
            Growth::NotGrowing
        );
        assert_eq!(
            growth_at_rate(50.0, Some(100.0), Some(0.1)),
            Growth::NotGrowing
        );
        assert_eq!(
            growth_at_rate(50.0, Some(100.0), None),
            Growth::NotEnoughHistory
        );
        assert_eq!(
            growth_at_rate(50.0, None, Some(1.0)),
            Growth::NotEnoughHistory
        );
        let now = at("2026-12-16T12:00:00.000Z")?;
        let day =
            |days_ago: i64, value: f64| (now.timestamp_millis() - days_ago * DAY_MS as i64, value);
        // Daily changes 1, 1, 10, 1: the median, 1, which one burst cannot swing.
        let samples = [
            day(4, 0.0),
            day(3, 1.0),
            day(2, 2.0),
            day(1, 12.0),
            day(0, 13.0),
        ];
        assert_eq!(
            median_daily_change(&samples, now.timestamp_millis(), 14.0, 3),
            Some(1.0)
        );
        // Too few changes, or days that do not follow one another.
        assert_eq!(
            median_daily_change(&samples[..3], now.timestamp_millis(), 14.0, 3),
            None
        );
        assert_eq!(
            median_daily_change(
                &[day(6, 0.0), day(3, 1.0), day(0, 2.0)],
                now.timestamp_millis(),
                14.0,
                1
            ),
            None
        );
        // An odd count's median is its middle; an even count's, the mean of the middle two.
        assert_eq!(
            median_daily_change(
                &[day(3, 0.0), day(2, 2.0), day(1, 3.0), day(0, 7.0)],
                now.timestamp_millis(),
                14.0,
                2
            ),
            Some(2.0)
        );
        assert_eq!(
            median_daily_change(
                &[
                    day(4, 0.0),
                    day(3, 2.0),
                    day(2, 3.0),
                    day(1, 7.0),
                    day(0, 8.0)
                ],
                now.timestamp_millis(),
                14.0,
                2
            ),
            Some(1.5)
        );
        // Samples older than the two weeks are not read.
        assert_eq!(
            median_daily_change(
                &[day(20, 0.0), day(19, 5.0), day(18, 9.0)],
                now.timestamp_millis(),
                14.0,
                1
            ),
            None
        );
        Ok(())
    }

    #[test]
    fn a_result_gets_its_trend_and_when_it_runs_out_from_the_samples() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        let result = evaluate_postgres(
            Some(PostgresReading {
                in_use: 50.0,
                max: 100.0,
            }),
            false,
        );
        let trend: Vec<TrendPoint> = (0..5)
            .map(|days_ago| TrendPoint {
                time: now.timestamp_millis() - (4 - days_ago) * DAY_MS as i64,
                value: 46.0 + days_ago as f64,
                limit: Some(100.0),
            })
            .collect();
        let trends = HashMap::from([(
            series_key("postgres-connections", "postgres"),
            trend.clone(),
        )]);
        let outlook = with_outlook(result.clone(), &trends, now);
        assert_eq!(outlook.trend.as_deref(), Some(&trend[..]));
        let forecast = outlook.forecast.ok_or("forecast")?;
        assert_eq!(forecast.growth, Growth::Days(50.0));
        assert_eq!(forecast.per_day, Some(1.0));
        assert_eq!(forecast.basis, Some(ForecastBasis::Samples));
        assert_eq!(
            forecast.full_at.as_deref(),
            Some("2027-02-04T12:00:00.000Z")
        );
        // No samples: the trend is empty, and there is not enough history.
        let fresh = with_outlook(result, &HashMap::new(), now);
        assert_eq!(fresh.trend, Some(Vec::new()));
        assert_eq!(
            fresh
                .forecast
                .map(|forecast| (forecast.growth, forecast.basis)),
            Some((Growth::NotEnoughHistory, None))
        );
        // A Valkey with no maxmemory has a trend and no forecast; an Unknown result is as it was.
        let unlimited = evaluate_valkey(
            &[valkey(CapacityValkey::Valkey, Some(5.0), Some(0.0))],
            85.0,
            false,
        );
        let unlimited = with_outlook(unlimited, &HashMap::new(), now);
        assert_eq!(
            (unlimited.trend.is_some(), unlimited.forecast.is_none()),
            (true, true)
        );
        let unknown = evaluate_postgres(None, false);
        assert_eq!(with_outlook(unknown.clone(), &HashMap::new(), now), unknown);
        Ok(())
    }

    #[test]
    fn a_result_near_its_limit_is_critical_at_the_line_health_calls_a_fix() -> TestResult {
        let valkey_at = |used: f64, refuse: f64| {
            evaluate_valkey(
                &[valkey(CapacityValkey::Valkey, Some(used), Some(100.0))],
                refuse,
                false,
            )
        };
        assert!(!is_critical(&valkey_at(84.0, 0.0)));
        assert!(is_critical(&valkey_at(85.0, 0.0)));
        // Already refusing bulk telemetry from a lower line.
        assert!(is_critical(&valkey_at(80.0, 75.0)));
        // No maxmemory: never critical, though near its limit.
        let unlimited = evaluate_valkey(
            &[valkey(CapacityValkey::Valkey, Some(5.0), Some(0.0))],
            85.0,
            false,
        );
        assert_eq!(unlimited.state, CapacityState::NearLimit);
        assert!(!is_critical(&unlimited));
        assert!(!is_critical(&evaluate_queues(
            &[queue("Worker", Some(59.0 * MINUTE))],
            false,
            false
        )));
        assert!(is_critical(&evaluate_queues(
            &[queue("Worker", Some(60.0 * MINUTE))],
            false,
            false
        )));
        assert!(!is_critical(&clickhouse_disk_at(89.9, true, None)));
        assert!(is_critical(&clickhouse_disk_at(90.0, false, None)));
        assert!(!is_critical(&clickhouse_disk_at(93.0, false, Some(95.0))));
        assert!(is_critical(&clickhouse_disk_at(95.0, false, Some(95.0))));
        // Healthy is never critical.
        assert!(!is_critical(&clickhouse_disk_at(50.0, false, None)));
        let disk_at = |percent: f64| {
            evaluate_postgres_disk(
                Some(PostgresDiskReading {
                    total_bytes: Some(100.0),
                    used_bytes: Some(percent),
                    source: None,
                }),
                false,
            )
        };
        assert!(!is_critical(&disk_at(89.0)));
        assert!(is_critical(&disk_at(90.0)));
        Ok(())
    }

    #[test]
    fn the_answer_is_in_the_keys_the_capacity_page_parses() -> TestResult {
        let now = at("2026-12-16T12:00:00.000Z")?;
        let mut facts = facts();
        facts.install_kind = Some(InstallKind::Kubernetes);
        facts.queue_jobs_run_by = Some(QueueJobsRunBy::App);
        facts.valkey = vec![valkey(CapacityValkey::Valkey, Some(5.0), Some(0.0))];
        let answer = serde_json::to_value(answer(
            &facts,
            &NearLimitBefore::new(),
            &HashMap::new(),
            now,
        ))?;
        assert_eq!(answer["checkedAt"], "2026-12-16T12:00:00.000Z");
        let results = answer["results"].as_array().ok_or("results")?;
        assert_eq!(results.len(), 6);
        assert_eq!(results[0]["check"], "valkey-memory");
        assert_eq!(results[0]["state"], "near-limit");
        assert_eq!(results[0]["setting"], "valkey-memory");
        assert_eq!(
            results[0]["valkey"],
            serde_json::json!({"instance": "valkey", "usedBytes": 5.0, "maxBytes": 0.0, "percent": null})
        );
        assert_eq!(results[0]["refusePercent"], 0.0);
        assert_eq!(results[0]["installKind"], "kubernetes");
        assert_eq!(
            results[1]["queue"],
            serde_json::json!({"queue": "Worker", "oldestWaitingMs": 0.0})
        );
        assert_eq!(results[1]["queueJobsRunBy"], "app");
        assert_eq!(results[1]["forecast"]["state"], "not-enough-history");
        assert_eq!(results[1]["forecast"]["basis"], serde_json::Value::Null);
        assert_eq!(results[1]["trend"], serde_json::json!([]));
        assert_eq!(results[2]["postgres"]["percent"], 10.0);
        assert_eq!(results[2]["setting"], "pgbouncer");
        assert_eq!(results[3]["postgresDisk"]["percent"], 20.0);
        assert_eq!(results[3]["setting"], "postgres-disk-chart");
        assert_eq!(results[4]["clickhouseDisk"]["host"], "clickhouse-0");
        assert_eq!(results[4]["clickhouseDisk"]["diskName"], "default");
        assert_eq!(results[4]["nearLimitPercent"], 80.0);
        assert_eq!(results[4]["setting"], "clickhouse-disk-kubernetes");
        assert_eq!(results[5]["probe"]["probeName"], "Probe EU");
        assert_eq!(results[5]["connectedProbes"], 1);
        assert!(results[5].get("isNotApplicable").is_none());
        assert!(results[5].get("queueJobsRunBy").is_none());
        // Days, with when it fills.
        let days = serde_json::to_value(to_forecast(
            Growth::Days(2.0),
            Some(3.0),
            Some(ForecastBasis::Samples),
            now,
        ))?;
        assert_eq!(
            days,
            serde_json::json!({"state": "days", "days": 2.0, "perDay": 3.0, "basis": "samples", "fullAt": "2026-12-18T12:00:00.000Z"})
        );
        Ok(())
    }

    #[test]
    fn evaluates_pgbouncer_pools_and_serializes_expected_shape(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Unreadable PgBouncer -> Unknown with PgBouncerPools setting (never falls back to PG).
        let mut f = facts();
        f.postgres = Some(PostgresReading {
            in_use: 99.0,
            max: 100.0,
        });
        f.pgbouncer = Some(None);
        let results = evaluate(&f, &NearLimitBefore::new());
        assert_eq!(results[2].state, CapacityState::Unknown);
        assert_eq!(results[2].setting, CapacitySetting::PgBouncerPools);
        assert!(results[2].postgres.is_none());
        assert!(results[2].pgbouncer.is_none());

        // Pool full with 0 clients waiting -> Healthy.
        f.pgbouncer = Some(Some(PgBouncerReading {
            clients_waiting: vec![0.0, 0.0],
            max_wait_ms: 0.0,
            server_connections: Some(200.0),
            pool_size: Some(200.0),
        }));
        let healthy = evaluate(&f, &NearLimitBefore::new());
        assert_eq!(healthy[2].state, CapacityState::Healthy);
        assert!(!is_critical(&healthy[2]));
        assert_eq!(healthy[2].scope(), None);

        // Waiting at both reads (<1s) -> NearLimit, non-critical.
        f.pgbouncer = Some(Some(PgBouncerReading {
            clients_waiting: vec![2.0, 3.0],
            max_wait_ms: 400.0,
            server_connections: Some(200.0),
            pool_size: Some(200.0),
        }));
        let near = evaluate(&f, &NearLimitBefore::new());
        assert_eq!(near[2].state, CapacityState::NearLimit);
        assert!(!is_critical(&near[2]));
        let json = serde_json::to_value(&near[2])?;
        assert_eq!(json["setting"], "pgbouncer-pools");
        assert_eq!(
            json["pgbouncer"],
            serde_json::json!({
                "clientsWaiting": [2.0, 3.0],
                "maxWaitMs": 400.0,
                "serverConnections": 200.0,
                "poolSize": 200.0
            })
        );

        // Max wait >= 10s -> Critical.
        f.pgbouncer = Some(Some(PgBouncerReading {
            clients_waiting: vec![1.0, 0.0],
            max_wait_ms: 12_000.0,
            server_connections: Some(200.0),
            pool_size: Some(200.0),
        }));
        let crit = evaluate(&f, &NearLimitBefore::new());
        assert_eq!(crit[2].state, CapacityState::NearLimit);
        assert!(is_critical(&crit[2]));
        Ok(())
    }
}
