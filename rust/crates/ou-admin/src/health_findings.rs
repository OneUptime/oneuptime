//! OneUptime Health's checks, as this release makes them
//! ([`PgInstallationHealthFindings`]): that PostgreSQL, ClickHouse and Valkey
//! answer, and how each fares (`postgres_health`, `clickhouse_health`,
//! `valkey_health`); ClickHouse's disks; the migrations; the background
//! queues and who works them, the scheduled jobs (`scheduled_jobs`) and the
//! jobs that keep failing; OneUptime's own checks and the global Runners
//! (`own_work`); the global probes; when OneUptime itself was not receiving
//! (`receiving_history`); the clocks (`clock_skew`); the heartbeat to whoever
//! watches this server from outside; this server's own settings and the TLS
//! certificates of HOST (`tls_certificates`); the Slack and Microsoft Teams
//! apps it runs with (`workspace_apps`); the server setup checklist's open
//! steps (`server_setup`). Each finding has the id and the
//! words of OneUptime Health's catalogue (`health_catalogue`), as the Admin
//! Dashboard and `npm run doctor` read them (#14399); each check this release
//! does not make is said as one that did not run, and why. The checks that
//! read more than a datastore's ping run at once, each within a deadline.
//!
//! It answers `GET /status/health` ([`InstallationHealthFindings`]) and
//! `GET /api/admin/health`.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError};
use ou_config::setup::{EncryptionSettings, InstallKind};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::ReplicaReads;
use ou_jobs::QueueWorkerRelease;
use ou_log_redaction::scrub_secrets_from_message;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row as _};
use url::Url;

use crate::address_check::AddressCheckStore;
use crate::clickhouse_health::{CLICKHOUSE_HEALTH_CHECK, CLICKHOUSE_HEALTH_FINDINGS};
use crate::clickhouse_insert_refusals::INSERT_REFUSALS_KEY;
use crate::clickhouse_schema::CLICKHOUSE_SCHEMA_DRIFT;
use crate::clock_skew::CLOCKS_CHECK;
use crate::custom_channels::{CUSTOM_CHANNELS_CHECK, CUSTOM_CHANNEL_FAILING};
use crate::custom_domain_renewals::CUSTOM_DOMAIN_CERTIFICATES_NOT_RENEWED;
use crate::delivery_ledger::{
    EMAIL_BOUNCE_RATE_HIGH, EMAIL_COMPLAINT_RATE_HIGH, NOTIFICATION_DELIVERY_CHECK,
    ON_CALL_PAGES_FAILING, ON_CALL_POLICY_RUNS_NOT_STARTED,
};
use crate::enterprise_license::{
    LicenseSource, ENTERPRISE_LICENSE_CHECK, ENTERPRISE_LICENSE_FINDING,
};
use crate::extended_channels::{
    ExtendedChannelSource, EXTENDED_SENDING_CHANNELS_CHECK, EXTENDED_SENDING_CHANNEL_FAILING,
};
use crate::global_probe_release::GLOBAL_PROBE_RELEASE;
use crate::global_probes_behind::{
    DevicePollCapacitySource, GLOBAL_PROBE_BEHIND, GLOBAL_PROBE_DEVICES_BEHIND,
};
use crate::health_catalogue::{catalogue, HealthFinding, HealthUnchecked, UncheckedReason};
use crate::host_checks::{
    CLUSTER_CHECK, CLUSTER_CHECKS_OVERDUE, HOST_CHECK, HOST_CHECKS_CHECK, HOST_CHECKS_OVERDUE,
};
use crate::network_check::NetworkCheckStore;
use crate::own_work::{process_started_at, GLOBAL_RUNNERS_CHECK, OWN_CHECKS_CHECK};
use crate::postgres_health::{
    PostgresHealthSettings, POSTGRES_HEALTH_CHECK, POSTGRES_HEALTH_FINDINGS,
};
use crate::probe_fleet::{PROBE_FLEET_CHECK, PROBE_FLEET_FINDINGS};
use crate::probe_scheduling::PROBE_SCHEDULING_METRICS_KEY;
use crate::probe_work_refusals::PROBE_WORK_REFUSED;
use crate::process_health::{PROCESSES_CHECK, PROCESS_FINDINGS};
use crate::process_registry::ProcessRegistryKeys;
use crate::queue_health::QueueWorkers;
use crate::read_replica::POSTGRES_READ_REPLICA;
use crate::realtime_connections::{
    RealtimeConnectionsKeys, REALTIME_CONNECTIONS_CHECK, REALTIME_CONNECTIONS_FINDINGS,
};
use crate::receiving_history::{RECEIVING_CHECK, RECEIVING_FINDINGS};
use crate::runtime_config::RuntimeConfigFacts;
use crate::scheduled_jobs::{ScheduledJobsSource, SCHEDULED_JOBS_CHECK, SCHEDULED_JOBS_FINDINGS};
use crate::server_setup::{
    ServerSetupSource, MASTER_ADMIN_WITHOUT_2FA, OUTAGE_NOTIFICATIONS_REACH_NOBODY,
    SERVER_SETUP_CHECK, SETUP_FINDING_PREFIX,
};
use crate::shared_visitor_addresses::{SHARED_VISITOR_ADDRESSES, SHARED_VISITOR_ADDRESSES_CHECK};
use crate::status_health::{InstallationHealthFinding, InstallationHealthFindings, StatusHealth};
use crate::telemetry_refusals::{
    TelemetryRefusalsKeys, TELEMETRY_REFUSALS_CHECK, TELEMETRY_REFUSALS_FINDINGS,
};
use crate::tls_certificates::TlsCertificateSettings;
use crate::twilio_callbacks::{
    TWILIO_CALLBACKS_CHECK, TWILIO_CALLBACKS_NOT_REACHING, TWILIO_CALLBACKS_REFUSED,
};
use crate::update_available::UpdateSource;
use crate::upgrade_health::{UPGRADE_IN_PROGRESS, UPGRADE_STUCK};
use crate::valkey_health::{
    CounterWindow, ValkeyInfo, COUNTER_READINGS_KEY, DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT,
    VALKEY_HEALTH_CHECK, VALKEY_HEALTH_FINDINGS,
};
use crate::workspace_apps::{WorkspaceAppSource, WORKSPACE_APPS_CHECK, WORKSPACE_APP_FAILING};

mod checks;
mod evaluate;
mod migrations;
#[cfg(test)]
mod tests;

use migrations::{baseline_migrations, UNKNOWN_DATE};
pub(crate) use migrations::{
    kubernetes_name, migrated_by_ahead, migration_timestamp, newest_migration_timestamp,
    schema_migrations_ahead,
};
pub use migrations::{
    migration_fix_on, MigrateJob, MigrationFacts, MigrationFixOn, MigrationsAhead,
    PendingMigrationFailure, ShippedMigrations,
};

/// Alive window for global probes before considered disconnected (5 minutes).
pub const GLOBAL_PROBE_ALIVE_WINDOW_SECS: i64 = 300;
/// Cache key storing the latest `SelfHeartbeat:Send` attempt JSON.
pub const SELF_HEARTBEAT_CACHE_KEY: &str = "self-heartbeat-last-attempt";
/// The queue on-call paging runs on (`PAGING_QUEUE`).
pub const PAGING_QUEUE: &str = "WorkerCritical";
/// The queue notifications are sent from (`NOTIFICATIONS_QUEUE`).
pub const NOTIFICATIONS_QUEUE: &str = "WorkerNotifications";

/// The audit log's queue (`AUDIT_LOG_WRITE_QUEUE_NAME`): its failed jobs hold
/// entries ClickHouse never stored, kept nowhere else.
const AUDIT_LOG_WRITE_QUEUE: &str = "AuditLogWrite";
/// Audit log entries ClickHouse did not store (`AuditLogEntriesNotStored`).
pub const AUDIT_LOG_ENTRIES_NOT_STORED: &str = "audit-log-entries-not-stored";
/// The queued jobs of the release before an update, which no server has read (`#16933`).
const EARLIER_RELEASE_JOBS_NOT_READ: &str = "earlier-release-jobs-not-read";

/// The longest reason of a failed job a finding quotes.
const MAX_REASON_LENGTH: usize = 300;

/// The checks this release makes: the rest of OneUptime Health's checks are
/// said as not made (`InstallationHealthCheck`).
pub const CHECKS_MADE: &[&str] = &[
    "postgres",
    "clickhouse",
    "valkey",
    VALKEY_HEALTH_CHECK,
    POSTGRES_HEALTH_CHECK,
    CLICKHOUSE_HEALTH_CHECK,
    "migrations",
    "clickhouse-disk",
    "queues",
    "queue-workers",
    SCHEDULED_JOBS_CHECK,
    "queue-job-failures",
    OWN_CHECKS_CHECK,
    "self-heartbeat",
    RECEIVING_CHECK,
    CLOCKS_CHECK,
    "global-probes",
    GLOBAL_RUNNERS_CHECK,
    PROCESSES_CHECK,
    ENTERPRISE_LICENSE_CHECK,
    NOTIFICATION_DELIVERY_CHECK,
    PROBE_FLEET_CHECK,
    SHARED_VISITOR_ADDRESSES_CHECK,
    CUSTOM_CHANNELS_CHECK,
    EXTENDED_SENDING_CHANNELS_CHECK,
    TWILIO_CALLBACKS_CHECK,
    HOST_CHECKS_CHECK,
    WORKSPACE_APPS_CHECK,
    TELEMETRY_REFUSALS_CHECK,
    REALTIME_CONNECTIONS_CHECK,
    "runtime-config",
    "tls-certificates",
    "version",
    SERVER_SETUP_CHECK,
];

/// How long the reads of one check may take, so the answer comes well within
/// the ten seconds `npm run doctor` waits for it
/// (`INSTALLATION_HEALTH_READ_DEADLINE_IN_MS`).
const READ_DEADLINE: Duration = Duration::from_secs(6);

/// Node's check of the Valkey its queues had of their own. They are in
/// PostgreSQL now (#14694), so there is none to check, and none to say was not.
pub(crate) const QUEUE_VALKEY_CHECK: &str = "queue-valkey";

/// The queues OneUptime puts jobs in: each needs a server that takes them. Of
/// another - `Telemetry`, where the batches wait that a Node.js server had
/// taken before the update - it is said only while jobs wait in it.
pub const MONITORED_QUEUES: [&str; 11] = [
    PAGING_QUEUE,
    NOTIFICATIONS_QUEUE,
    "Worker",
    "RecordCreatedFollowUp",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "Workflow",
    "Runbook",
    "AIInvestigation",
    "AuditLogWrite",
    "MarketingEvent",
];

/// Each kind of finding this release's checks find, and the check that finds
/// it. A check that ran and did not find a kind says it is gone; a kind no
/// check of this release finds - one Node's checks found - is never said gone
/// by this release's checks (the record of findings,
/// `crate::health_history`).
const CHECK_OF_FINDING: &[(&str, &str)] = &[
    ("postgres", "postgres"),
    (POSTGRES_READ_REPLICA, "postgres"),
    ("clickhouse", "clickhouse"),
    ("valkey", "valkey"),
    ("clickhouse-disk", "clickhouse-disk"),
    (
        crate::clickhouse_disk_forecast::CLICKHOUSE_DISK_FORECAST,
        "clickhouse-disk",
    ),
    ("migrations-pending", "migrations"),
    ("migration-failed", "migrations"),
    ("startup-migration-failed", "migrations"),
    ("database-newer-than-app", "migrations"),
    (UPGRADE_IN_PROGRESS, "migrations"),
    (UPGRADE_STUCK, "migrations"),
    (CLICKHOUSE_SCHEMA_DRIFT, "migrations"),
    ("queue-backlog", "queues"),
    (AUDIT_LOG_ENTRIES_NOT_STORED, "queues"),
    (EARLIER_RELEASE_JOBS_NOT_READ, "queues"),
    ("background-jobs-failing", "queue-job-failures"),
    ("no-queue-workers", "queue-workers"),
    ("scheduled-jobs-overdue", "queue-workers"),
    ("own-checks-not-running", OWN_CHECKS_CHECK),
    ("global-runner-silent", GLOBAL_RUNNERS_CHECK),
    (ENTERPRISE_LICENSE_FINDING, ENTERPRISE_LICENSE_CHECK),
    (ON_CALL_PAGES_FAILING, NOTIFICATION_DELIVERY_CHECK),
    (ON_CALL_POLICY_RUNS_NOT_STARTED, NOTIFICATION_DELIVERY_CHECK),
    (EMAIL_COMPLAINT_RATE_HIGH, NOTIFICATION_DELIVERY_CHECK),
    (EMAIL_BOUNCE_RATE_HIGH, NOTIFICATION_DELIVERY_CHECK),
    (SHARED_VISITOR_ADDRESSES, SHARED_VISITOR_ADDRESSES_CHECK),
    (CUSTOM_CHANNEL_FAILING, CUSTOM_CHANNELS_CHECK),
    (
        EXTENDED_SENDING_CHANNEL_FAILING,
        EXTENDED_SENDING_CHANNELS_CHECK,
    ),
    (TWILIO_CALLBACKS_REFUSED, TWILIO_CALLBACKS_CHECK),
    (TWILIO_CALLBACKS_NOT_REACHING, TWILIO_CALLBACKS_CHECK),
    (HOST_CHECK, HOST_CHECKS_CHECK),
    (CLUSTER_CHECK, HOST_CHECKS_CHECK),
    (HOST_CHECKS_OVERDUE, HOST_CHECKS_CHECK),
    (CLUSTER_CHECKS_OVERDUE, HOST_CHECKS_CHECK),
    (WORKSPACE_APP_FAILING, WORKSPACE_APPS_CHECK),
    ("self-heartbeat-not-taken", "self-heartbeat"),
    ("clock-skew", CLOCKS_CHECK),
    ("clock-skew-unchecked", CLOCKS_CHECK),
    ("global-probe-disconnected", "global-probes"),
    (PROBE_WORK_REFUSED, "global-probes"),
    (GLOBAL_PROBE_RELEASE, "global-probes"),
    (GLOBAL_PROBE_BEHIND, "global-probes"),
    (GLOBAL_PROBE_DEVICES_BEHIND, "global-probes"),
    ("shipped-encryption-secret", "runtime-config"),
    ("insecure-tls-bypass", "runtime-config"),
    ("trusted-ca-certificate-expiry", "runtime-config"),
    ("trusted-ca-certificates-unreadable", "runtime-config"),
    ("shipped-probe-key", "runtime-config"),
    ("shipped-cluster-key", "runtime-config"),
    ("shipped-datastore-password", "runtime-config"),
    ("inbound-email-secret-missing", "runtime-config"),
    ("database-tls-unverified", "runtime-config"),
    ("telemetry-fire-and-forget", "runtime-config"),
    ("encryption-secret-mismatch", "runtime-config"),
    ("encryption-secret-unchecked", "runtime-config"),
    ("invalid-environment-config", "runtime-config"),
    ("chart-configuration", "runtime-config"),
    ("tls-certificate-expiry", "tls-certificates"),
    ("tls-served-certificate", "tls-certificates"),
    (CUSTOM_DOMAIN_CERTIFICATES_NOT_RENEWED, "tls-certificates"),
    ("update-available", "version"),
];

/// The check of this release that finds a finding of `kind` (its
/// `InstallationHealthFindingId`), or `None` when none does.
pub fn check_of_finding(kind: &str) -> Option<&'static str> {
    if POSTGRES_HEALTH_FINDINGS.contains(&kind) {
        return Some(POSTGRES_HEALTH_CHECK);
    }
    if VALKEY_HEALTH_FINDINGS.contains(&kind) {
        return Some(VALKEY_HEALTH_CHECK);
    }
    if CLICKHOUSE_HEALTH_FINDINGS.contains(&kind) {
        return Some(CLICKHOUSE_HEALTH_CHECK);
    }
    if RECEIVING_FINDINGS.contains(&kind) {
        return Some(RECEIVING_CHECK);
    }
    if PROCESS_FINDINGS.contains(&kind) {
        return Some(PROCESSES_CHECK);
    }
    if SCHEDULED_JOBS_FINDINGS.contains(&kind) {
        return Some(SCHEDULED_JOBS_CHECK);
    }
    if PROBE_FLEET_FINDINGS.contains(&kind) {
        return Some(PROBE_FLEET_CHECK);
    }
    if TELEMETRY_REFUSALS_FINDINGS.contains(&kind) {
        return Some(TELEMETRY_REFUSALS_CHECK);
    }
    if REALTIME_CONNECTIONS_FINDINGS.contains(&kind) {
        return Some(REALTIME_CONNECTIONS_CHECK);
    }
    // The server setup checklist's steps (`setup-email`), and the two said in
    // words of their own.
    if kind.starts_with(SETUP_FINDING_PREFIX)
        || kind == MASTER_ADMIN_WITHOUT_2FA
        || kind == OUTAGE_NOTIFICATIONS_REACH_NOBODY
    {
        return Some(SERVER_SETUP_CHECK);
    }
    CHECK_OF_FINDING
        .iter()
        .find(|(finding, _)| *finding == kind)
        .map(|(_, check)| *check)
}

/// Cached record of the latest `SelfHeartbeat:Send` attempt (`SelfHeartbeatHealth.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfHeartbeatAttemptSummary {
    /// ISO-8601 timestamp when the attempt ran.
    pub at: String,
    /// HTTP status code answered by the monitor, if any.
    pub status_code: Option<u16>,
    /// Scrubbed error when no HTTP response arrived.
    pub error: Option<String>,
}

/// External self-heartbeat health snapshot attached to `/api/admin/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationHealthSelfHeartbeat {
    /// Host extracted from `SELF_HEARTBEAT_URL` (never the secret path/query).
    pub host: String,
    /// Latest recorded attempt, if any.
    pub last_attempt: Option<SelfHeartbeatAttemptSummary>,
}

/// Extracts `host[:port]` from an `http` or `https` `SELF_HEARTBEAT_URL`.
pub fn parse_self_heartbeat_host(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    match parsed.port() {
        Some(port) => Some(format!("{host}:{port}")),
        None => Some(host.to_string()),
    }
}

/// Strictly parses a cached `SelfHeartbeatAttemptSummary` JSON payload.
pub fn parse_self_heartbeat_attempt(raw: &str) -> Option<SelfHeartbeatAttemptSummary> {
    let mut parsed: SelfHeartbeatAttemptSummary = serde_json::from_str(raw).ok()?;
    DateTime::parse_from_rfc3339(&parsed.at).ok()?;
    if let Some(code) = parsed.status_code {
        if !(100..=599).contains(&code) {
            return None;
        }
        parsed.error = None;
        return Some(parsed);
    }
    let err = parsed.error.as_deref()?.trim();
    if err.is_empty() {
        return None;
    }
    parsed.error = Some(err.chars().take(200).collect());
    Some(parsed)
}

/// Returns `true` when the outside heartbeat attempt succeeded with HTTP 2xx.
pub fn is_self_heartbeat_taken(attempt: &SelfHeartbeatAttemptSummary) -> bool {
    attempt
        .status_code
        .is_some_and(|code| (200..300).contains(&code))
}

/// The limits [`PgInstallationHealthFindings`] judges by: OneUptime Health's
/// own (`health_catalogue.json`'s `limits`), unless a test sets its own.
#[derive(Debug, Clone)]
pub struct HealthThresholds {
    /// More jobs than this waiting in one queue is a backlog, where how long
    /// they have waited could not be read (`QUEUE_BACKLOG_LIMIT`).
    pub queue_backlog: u64,
    /// Jobs of one queue that failed in the last 15 minutes that make it failing
    /// (`QUEUE_JOB_FAILURES_FAILING_COUNT`).
    pub queue_job_failures: u64,
    /// Free room on a ClickHouse disk below which it is worth a look
    /// (`CLICKHOUSE_DISK_WARN_FREE_PERCENT`).
    pub disk_warn_free_percent: f64,
    /// Free room on a ClickHouse disk below which it is something to fix
    /// (`CLICKHOUSE_DISK_FIX_FREE_PERCENT`).
    pub disk_fix_free_percent: f64,
}

impl Default for HealthThresholds {
    fn default() -> Self {
        let limits = &catalogue().limits;
        Self {
            queue_backlog: limits.queue_backlog,
            queue_job_failures: limits.queue_job_failures_failing_count,
            disk_warn_free_percent: limits.clickhouse_disk_warn_free_percent,
            disk_fix_free_percent: limits.clickhouse_disk_fix_free_percent,
        }
    }
}

/// Overall health summary level reported by `/api/admin/health`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OverallHealthStatus {
    /// All datastores reachable and no `Warn` or `Fix` findings.
    Healthy,
    /// Non-critical `Warn` findings present, no critical `Fix` findings.
    Degraded,
    /// Critical `Fix` findings present (unreachable datastore, critical backlog/disk, etc.).
    Unhealthy,
}

/// ClickHouse disk usage entry from `system.disks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickHouseDiskStatus {
    /// Disk name.
    pub name: String,
    /// Free bytes.
    pub free_bytes: u64,
    /// Total bytes.
    pub total_bytes: u64,
    /// Percent full (`0.0..=100.0`).
    pub used_percent: f64,
}

/// PostgreSQL health snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostgresHealthStatus {
    /// Whether PostgreSQL responded to `SELECT 1`.
    pub reachable: bool,
    /// Round-trip latency in milliseconds.
    pub latency_ms: u64,
    /// Active connection count from `pg_stat_activity`, when readable.
    pub active_connections: Option<i64>,
    /// Server version string, when readable.
    pub server_version: Option<String>,
    /// Error detail if unreachable.
    pub error: Option<String>,
}

/// ClickHouse health snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickHouseHealthStatus {
    /// Whether a ClickHouse client is configured.
    pub configured: bool,
    /// Whether ClickHouse responded to `ping()`.
    pub reachable: bool,
    /// Round-trip latency in milliseconds.
    pub latency_ms: Option<u64>,
    /// Reported disks from `system.disks`.
    pub disks: Vec<ClickHouseDiskStatus>,
    /// Error detail if unreachable.
    pub error: Option<String>,
}

/// Valkey/Redis health snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValkeyHealthStatus {
    /// Whether a Valkey cache client is configured.
    pub configured: bool,
    /// Whether Valkey responded to a ping read.
    pub reachable: bool,
    /// Round-trip latency in milliseconds.
    pub latency_ms: Option<u64>,
    /// Error detail if unreachable.
    pub error: Option<String>,
}

/// Migration status snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationHealthStatus {
    /// Whether the migrations table exists in PostgreSQL.
    pub table_present: bool,
    /// Number of recorded applied migrations.
    pub applied_count: u64,
    /// Latest recorded migration name, if any.
    pub latest_migration: Option<String>,
    /// `"GlobalConfig"."lastMigratedVersion"`, if recorded.
    pub last_migrated_version: Option<String>,
}

/// Per-queue backlog and liveness counters from `ou_jobs` and `ou_cron_leases`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueBacklogEntry {
    /// Queued jobs waiting to run.
    pub queued: u64,
    /// Currently running jobs.
    pub running: u64,
    /// Jobs dead-lettered in the last hour.
    pub dead_lettered_last_hour: u64,
    /// Number of active workers heartbeating on this queue, when inspected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers: Option<u64>,
    /// Release breakdown of active workers on this queue.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worker_releases: Vec<QueueWorkerRelease>,
    /// Scheduled runs overdue by more than 5 minutes, when inspected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overdue: Option<u64>,
}

/// Background queue health snapshot from `ou_jobs` and `ou_job_dead_letters`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueHealthStatus {
    /// Whether `ou_jobs` exists in PostgreSQL.
    pub table_present: bool,
    /// Total queued jobs across all queues.
    pub queued: u64,
    /// Total running jobs across all queues.
    pub running: u64,
    /// Total dead-lettered jobs in the last hour.
    pub dead_lettered_last_hour: u64,
    /// Per-queue breakdown.
    pub by_queue: BTreeMap<String, QueueBacklogEntry>,
}

/// Worker liveness snapshot from `ou_cron_leases`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerHealthStatus {
    /// Number of active cron leases currently held.
    pub active_cron_leases: u64,
    /// Distinct worker holder IDs holding active cron leases or running jobs.
    pub active_workers: u64,
}

/// Probe fleet connectivity snapshot from `"Probe"`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeFleetHealthStatus {
    /// Total non-deleted global probes.
    pub global_total: u64,
    /// Connected global probes within the alive window.
    pub global_connected: u64,
    /// Total non-deleted project probes.
    pub project_total: u64,
    /// Connected project probes.
    pub project_connected: u64,
}

/// What [`PgInstallationHealthFindings::evaluate_detailed`] found.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationHealthReport {
    /// Overall health classification (`healthy`, `degraded`, `unhealthy`).
    pub status: OverallHealthStatus,
    /// External monitor summary status (`ok` / `degraded`).
    pub status_health: StatusHealth,
    /// When the checks finished.
    pub checked_at: DateTime<Utc>,
    /// What OneUptime Health found, in its catalogue's words.
    pub findings: Vec<HealthFinding>,
    /// The checks that ran (`InstallationHealthCheck`), in the catalogue's order.
    pub checked: Vec<String>,
    /// The checks that did not run, and why, in the catalogue's order.
    pub unchecked: Vec<HealthUnchecked>,
    /// PostgreSQL status.
    pub postgres: PostgresHealthStatus,
    /// ClickHouse status.
    pub clickhouse: ClickHouseHealthStatus,
    /// Valkey status.
    pub valkey: ValkeyHealthStatus,
    /// Migration status.
    pub migrations: MigrationHealthStatus,
    /// Durable queue (`ou_jobs`) status.
    pub queues: QueueHealthStatus,
    /// Worker lease/activity status.
    pub workers: WorkerHealthStatus,
    /// Probe fleet connectivity status.
    pub probes: ProbeFleetHealthStatus,
    /// External self-heartbeat status, when `SELF_HEARTBEAT_URL` is configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_heartbeat: Option<InstallationHealthSelfHeartbeat>,
    /// The card's line of each report of the scheduled doctors OneUptime Health says
    /// (`hostChecks`, `HostChecksUtil.getLines`), when it says any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_checks: Option<Value>,
}

impl InstallationHealthReport {
    /// Projects detailed findings into the lightweight [`InstallationHealthFinding`] list
    /// consumed by `GET /status/health`.
    pub fn to_status_findings(&self) -> Vec<InstallationHealthFinding> {
        self.findings
            .iter()
            .map(|f| InstallationHealthFinding {
                id: f.id.clone(),
                level: f.level,
            })
            .collect()
    }

    /// Whether every check ran, and the datastores answered.
    pub fn is_complete(&self) -> bool {
        self.unchecked.is_empty()
    }
}

/// What the checks found, and which ran, while they run.
#[derive(Debug, Default)]
struct Checks {
    findings: Vec<HealthFinding>,
    not_run: BTreeMap<&'static str, UncheckedReason>,
    /// Those of a part this server is not meant to have: nobody is told of them.
    left_out: BTreeSet<&'static str>,
}

impl Checks {
    fn push(&mut self, finding: HealthFinding) {
        self.findings.push(finding);
    }

    fn not_run(&mut self, check: &'static str, reason: UncheckedReason) {
        self.not_run.entry(check).or_insert(reason);
    }

    fn failed(&mut self, check: &'static str, error: impl std::fmt::Display) {
        self.not_run(
            check,
            UncheckedReason::Failed(first_line(&error.to_string())),
        );
    }

    /// A check this server has nothing to read for.
    fn not_made(&mut self, check: &'static str, why: &str) {
        self.not_run(check, UncheckedReason::NotMade(why.to_string()));
    }

    /// A check of a part this server is not meant to have: its Valkey, where it runs without one.
    fn leave_out(&mut self, check: &'static str) {
        self.left_out.insert(check);
    }

    /// What `other` found, after what these found.
    fn merge(&mut self, other: Self) {
        self.findings.extend(other.findings);
        self.left_out.extend(other.left_out);
        for (check, reason) in other.not_run {
            self.not_run(check, reason);
        }
    }
}

/// The server's cache, as it answered just now.
struct CacheProbe {
    /// Whether it answers, which one the server keeps itself always does.
    answers: bool,
    /// Its Valkey, where it is one.
    valkey: ValkeyHealthStatus,
}

/// What reading Valkey's `INFO` gave: it, and what its counters grew by lately.
type ValkeyRead = Result<(ValkeyInfo, Option<CounterWindow>), CacheError>;

/// What `read` answers within [`READ_DEADLINE`], or that it did not.
async fn within_deadline<T>(read: impl Future<Output = T>) -> Result<T, UncheckedReason> {
    tokio::time::timeout(READ_DEADLINE, read)
        .await
        .map_err(|_| UncheckedReason::TimedOut(READ_DEADLINE.as_secs()))
}

/// The first line of what failed, scrubbed of credentials, as a check or
/// finding says it.
fn first_line(text: &str) -> String {
    let scrubbed = scrub_secrets_from_message(text);
    let line = scrubbed.lines().next().unwrap_or_default().trim();
    line.chars().take(MAX_REASON_LENGTH).collect()
}

/// OneUptime Health's checks, against this server's datastores.
#[derive(Clone)]
pub struct PgInstallationHealthFindings {
    pool: PgPool,
    read_replica: Option<ReplicaReads>,
    clickhouse: Option<Arc<ClickHouseClient>>,
    cache: Option<Arc<dyn CacheBackend>>,
    thresholds: HealthThresholds,
    monitored_queues: Vec<String>,
    queue_workers: QueueWorkers,
    self_heartbeat_host: Option<String>,
    install_kind: InstallKind,
    known_migrations: Option<Arc<ShippedMigrations>>,
    migration_fix_on: MigrationFixOn,
    applies_migrations: bool,
    app_version: String,
    is_enterprise_edition: Option<bool>,
    runtime_config: Option<(RuntimeConfigFacts, EncryptionSettings)>,
    tls_certificates: Option<TlsCertificateSettings>,
    postgres_health: PostgresHealthSettings,
    server_products: String,
    watching_since: DateTime<Utc>,
    scheduled_jobs: Option<Arc<dyn ScheduledJobsSource>>,
    updates: Option<Arc<dyn UpdateSource>>,
    process_registry_keys: ProcessRegistryKeys,
    license: Option<Arc<dyn LicenseSource>>,
    extended_channels: Option<Arc<dyn ExtendedChannelSource>>,
    workspace_apps: Option<Arc<dyn WorkspaceAppSource>>,
    server_setup: Option<Arc<dyn ServerSetupSource>>,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
    probe_scheduling_key: String,
    delivery_ledger_prefix: String,
    clickhouse_cluster: String,
    telemetry_refused_from_percent: u64,
    valkey_readings_key: String,
    telemetry_refusals_keys: TelemetryRefusalsKeys,
    realtime_connections_keys: RealtimeConnectionsKeys,
    address_check: Option<AddressCheckStore>,
    network_check: Option<NetworkCheckStore>,
    datastore_versions_read_on: Option<chrono::NaiveDate>,
    device_poll_capacity: Option<Arc<dyn DevicePollCapacitySource>>,
    disk_full_write_key: String,
    insert_refusals_key: String,
}

impl std::fmt::Debug for PgInstallationHealthFindings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgInstallationHealthFindings")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("thresholds", &self.thresholds)
            .field("monitored_queues", &self.monitored_queues)
            .field("self_heartbeat_host", &self.self_heartbeat_host)
            .field("install_kind", &self.install_kind)
            .finish_non_exhaustive()
    }
}

impl PgInstallationHealthFindings {
    /// Builds an evaluator backed by PostgreSQL `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            read_replica: None,
            clickhouse: None,
            cache: None,
            thresholds: HealthThresholds::default(),
            monitored_queues: Vec::new(),
            queue_workers: QueueWorkers::default(),
            self_heartbeat_host: None,
            install_kind: InstallKind::Unknown,
            known_migrations: baseline_migrations(),
            migration_fix_on: MigrationFixOn::default(),
            applies_migrations: false,
            app_version: ou_config::BUILD_VERSION.to_string(),
            is_enterprise_edition: None,
            runtime_config: None,
            tls_certificates: None,
            postgres_health: PostgresHealthSettings::default(),
            server_products: String::new(),
            watching_since: process_started_at(),
            scheduled_jobs: None,
            updates: None,
            process_registry_keys: ProcessRegistryKeys::default(),
            license: None,
            extended_channels: None,
            workspace_apps: None,
            server_setup: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            probe_scheduling_key: PROBE_SCHEDULING_METRICS_KEY.to_string(),
            delivery_ledger_prefix: String::new(),
            clickhouse_cluster: "oneuptime".to_string(),
            telemetry_refused_from_percent: DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT,
            valkey_readings_key: COUNTER_READINGS_KEY.to_string(),
            telemetry_refusals_keys: TelemetryRefusalsKeys::default(),
            realtime_connections_keys: RealtimeConnectionsKeys::default(),
            address_check: None,
            network_check: None,
            datastore_versions_read_on: None,
            device_poll_capacity: None,
            disk_full_write_key: ou_db_pg::disk_full_writes::DISK_FULL_WRITE_KEY.to_string(),
            insert_refusals_key: INSERT_REFUSALS_KEY.to_string(),
        }
    }

    /// Where the processes keep the inserts ClickHouse refused them: the
    /// Node release's key, or a test's own.
    pub fn with_insert_refusals_key(mut self, key: &str) -> Self {
        self.insert_refusals_key = key.to_string();
        self
    }

    /// Where the processes keep the last write PostgreSQL refused for its
    /// full disk: the Node release's key, or a test's own.
    pub fn with_disk_full_write_key(mut self, key: &str) -> Self {
        self.disk_full_write_key = key.to_string();
        self
    }

    /// Where what a global probe behind on its network devices needs to keep
    /// up is read, as its page reads it: its finding then says what to set.
    /// Without one, it says to raise the setting.
    pub fn with_device_poll_capacity(
        mut self,
        source: Option<Arc<dyn DevicePollCapacitySource>>,
    ) -> Self {
        self.device_poll_capacity = source;
        self
    }

    /// The day the datastores' versions are judged on, for their end of
    /// life: today, unless a test says otherwise.
    pub fn with_datastore_versions_read_on(mut self, day: chrono::NaiveDate) -> Self {
        self.datastore_versions_read_on = Some(day);
        self
    }

    /// Where the last address check is kept (`AddressCheckStore`): Valkey, and
    /// the process that ran it. The proxy it named is the one whose fix the live
    /// updates finding says. Without one, it is read from Valkey alone.
    pub fn with_address_check_store(mut self, store: AddressCheckStore) -> Self {
        self.address_check = Some(store);
        self
    }

    /// Where the last Network check is kept: Valkey, and the process that
    /// ran it. Without one, it is read from Valkey alone.
    pub fn with_network_check_store(mut self, store: NetworkCheckStore) -> Self {
        self.network_check = Some(store);
        self
    }

    /// Where the App servers count the live updates connections: the Node
    /// release's keys, or a test's own.
    pub fn with_realtime_connections_keys(mut self, keys: RealtimeConnectionsKeys) -> Self {
        self.realtime_connections_keys = keys;
        self
    }

    /// Where the processes that take telemetry write what they refuse: the
    /// Node release's keys, or a test's own.
    pub fn with_telemetry_refusals_keys(mut self, keys: TelemetryRefusalsKeys) -> Self {
        self.telemetry_refusals_keys = keys;
        self
    }

    /// `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`: the share of Valkey's
    /// memory from which this server refuses telemetry; 0 turns it off.
    pub fn with_telemetry_refused_from(mut self, percent: u64) -> Self {
        self.telemetry_refused_from_percent = percent;
        self
    }

    /// Keeps the readings of Valkey's counters under `key`, for tests that
    /// share a Valkey.
    pub fn with_valkey_readings_key(mut self, key: &str) -> Self {
        self.valkey_readings_key = key.to_string();
        self
    }

    /// `CLICKHOUSE_CLUSTER_NAME`: ClickHouse's health is read on every
    /// replica of it that answers.
    pub fn with_clickhouse_cluster(mut self, cluster: &str) -> Self {
        self.clickhouse_cluster = cluster.to_string();
        self
    }

    /// Where the scheduled jobs and the records of their runs are read: the
    /// worker of this process. Without one, the check of the scheduled jobs
    /// is not made: this process does not run the background jobs' code.
    pub fn with_scheduled_jobs(mut self, jobs: Option<Arc<dyn ScheduledJobsSource>>) -> Self {
        self.scheduled_jobs = jobs;
        self
    }

    /// The license the Enterprise module holds ([`crate::enterprise_license`]):
    /// none on the Community Edition, which has no license to judge.
    /// Where the server's WhatsApp and Telegram stand (`extended-sending-channels`).
    pub fn with_extended_channel_source(
        mut self,
        channels: Option<Arc<dyn ExtendedChannelSource>>,
    ) -> Self {
        self.extended_channels = channels;
        self
    }

    /// Where the App replicas write their probe scheduling views: the Node
    /// release's hash, or a test's own.
    pub fn with_probe_scheduling_key(mut self, key: &str) -> Self {
        self.probe_scheduling_key = key.to_string();
        self
    }

    /// Where the server's Slack and Microsoft Teams apps stand (`workspace-apps`).
    pub fn with_workspace_app_source(mut self, apps: Option<Arc<dyn WorkspaceAppSource>>) -> Self {
        self.workspace_apps = apps;
        self
    }

    /// Where the server's setup checklist is read (`server-setup`). Without
    /// one, that check is not made: this process reads no checklist.
    pub fn with_server_setup_source(mut self, setup: Option<Arc<dyn ServerSetupSource>>) -> Self {
        self.server_setup = setup;
        self
    }

    pub fn with_license_source(mut self, license: Option<Arc<dyn LicenseSource>>) -> Self {
        self.license = license;
        self
    }

    /// Which Enterprise features work now: the custom channels are read only while they are
    /// active (`custom-channels`). Without it, none is, as on the Community Edition.
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }

    /// Where the on-call pages are counted: under the Node release's keys,
    /// or under keys that start with `prefix`, a test's own.
    pub fn with_delivery_ledger_prefix(mut self, prefix: &str) -> Self {
        self.delivery_ledger_prefix = prefix.to_string();
        self
    }

    /// Where the server's processes keep their record: the Node release's
    /// keys, or a test's own ([`crate::process_registry`]).
    pub fn with_process_registry_keys(mut self, keys: ProcessRegistryKeys) -> Self {
        self.process_registry_keys = keys;
        self
    }

    /// What the update check stored, for what lies between this server's
    /// release and a newer one ([`crate::update_available`]).
    pub fn with_update_source(mut self, updates: Option<Arc<dyn UpdateSource>>) -> Self {
        self.updates = updates;
        self
    }

    /// `SERVER_PRODUCTS`: the products switched off until an admin saves their
    /// own. No global Runner is looked at while those it works for are off.
    pub fn with_server_products(mut self, starting_products: &str) -> Self {
        self.server_products = starting_products.to_string();
        self
    }

    /// Since when this server could tell that one of OneUptime's own checks
    /// did not run: when this process started, unless a test says otherwise.
    pub fn with_watching_since(mut self, since: DateTime<Utc>) -> Self {
        self.watching_since = since;
        self
    }

    /// The settings the PostgreSQL health check (`postgres-health`) reads: the
    /// size of PostgreSQL's volume, where the install says it, and whether
    /// OneUptime reaches PostgreSQL through PgBouncer.
    pub fn with_postgres_health(mut self, settings: PostgresHealthSettings) -> Self {
        self.postgres_health = settings;
        self
    }

    /// What this process says of its own settings, and the keys it encrypts
    /// with: the Environment configuration check (`runtime-config`) reads
    /// them. Without them that check is not made.
    pub fn with_runtime_config(
        mut self,
        facts: RuntimeConfigFacts,
        encryption: EncryptionSettings,
    ) -> Self {
        self.runtime_config = Some((facts, encryption));
        self
    }

    /// The settings the TLS certificate check (`tls-certificates`) reads:
    /// HOST, HTTP_PROTOCOL, PROVISION_SSL, SSL_CERTIFICATE_FILE and the
    /// authorities of your own this server trusts. Without them that check
    /// is not made.
    pub fn with_tls_certificates(mut self, settings: TlsCertificateSettings) -> Self {
        self.tls_certificates = Some(settings);
        self
    }

    /// Attaches PostgreSQL's read replica (`DATABASE_READ_REPLICA_HOST`), when there is one:
    /// the PostgreSQL check asks whether it answers, and says when it failed reads.
    pub fn with_read_replica(mut self, replica: Option<ReplicaReads>) -> Self {
        self.read_replica = replica;
        self
    }

    /// Attaches a ClickHouse client for live connectivity and `system.disks` checks.
    pub fn with_clickhouse(mut self, clickhouse: Arc<ClickHouseClient>) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Attaches a Valkey/cache backend for live connectivity checks.
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Customizes the limits the checks judge by.
    pub fn with_thresholds(mut self, thresholds: HealthThresholds) -> Self {
        self.thresholds = thresholds;
        self
    }

    /// Sets the queues that must have active worker heartbeats (`no-queue-workers` /
    /// `scheduled-jobs-overdue` findings).
    pub fn with_monitored_queues<I, S>(mut self, queues: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.monitored_queues = queues.into_iter().map(Into::into).collect();
        self
    }

    /// Who works the queues on this install: whom their findings' fixes name.
    pub(crate) fn with_queue_workers(mut self, workers: QueueWorkers) -> Self {
        self.queue_workers = workers;
        self
    }

    /// The queues this process takes jobs from.
    pub fn with_queues_worked_here<I, S>(mut self, queues: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.queue_workers.worked_here = queues.into_iter().map(Into::into).collect();
        self
    }

    /// Attaches the host extracted from `SELF_HEARTBEAT_URL` so health evaluation
    /// inspects `"self-heartbeat-last-attempt"` in cache.
    pub fn with_self_heartbeat_host(mut self, host: Option<String>) -> Self {
        self.self_heartbeat_host = host;
        self
    }

    /// How this server was installed: its findings' fixes and guides are this install's.
    pub fn with_install_kind(mut self, install_kind: InstallKind) -> Self {
        self.install_kind = install_kind;
        self
    }

    /// The migrations this release's database holds (the baseline's TypeORM
    /// migrations): the migrations check compares the database's with them.
    /// The release this server runs, which the latest release is compared with.
    pub fn with_app_version(mut self, version: &str) -> Self {
        self.app_version = version.to_string();
        self
    }

    /// The install whose steps a migration finding's fix names, and the
    /// values it fills them with (`getMigrationFixOn`).
    pub fn with_migration_fix_on(mut self, fix_on: MigrationFixOn) -> Self {
        self.migration_fix_on = fix_on;
        self
    }

    /// The migrations this release ships, in place of its baseline's; `None`
    /// says the migrations check could not be made.
    pub fn with_known_migrations(mut self, migrations: Option<Arc<ShippedMigrations>>) -> Self {
        self.known_migrations = migrations;
        self
    }

    /// Whether this server applies the migrations as it starts
    /// (`RUN_DATABASE_MIGRATIONS_ON_BOOT`): a pending or failed migration
    /// then offers to run them again here.
    pub fn with_applies_migrations(mut self, applies_migrations: bool) -> Self {
        self.applies_migrations = applies_migrations;
        self
    }

    /// Whether this is the Enterprise Edition: the queue pages a finding links to are its.
    pub fn with_enterprise_edition(mut self, is_enterprise_edition: Option<bool>) -> Self {
        self.is_enterprise_edition = is_enterprise_edition;
        self
    }
}

#[async_trait]
impl InstallationHealthFindings for PgInstallationHealthFindings {
    async fn findings(&self) -> Result<Vec<InstallationHealthFinding>, String> {
        let report = self.evaluate_detailed().await;
        Ok(report.to_status_findings())
    }
}
