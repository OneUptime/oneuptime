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
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, CacheError};
use ou_config::setup::{EncryptionSettings, InstallKind};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::ReplicaReads;
use ou_jobs::{
    PgJobQueue, QueueWorkerRelease, OVERDUE_SCHEDULED_JOB_AFTER, QUEUE_WORKER_HEARTBEAT_PREFIX,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row as _};
use url::Url;
use uuid::Uuid;

use crate::address_check::{AddressCheckProxy, AddressCheckStore};
use crate::clickhouse_health::{
    clickhouse_health_findings, read_clickhouse_health, ClickhouseHealthSnapshot,
    CLICKHOUSE_HEALTH_CHECK, CLICKHOUSE_HEALTH_FINDINGS,
};
use crate::clickhouse_insert_refusals::{
    insert_refusal_findings, read_insert_refusals, INSERT_REFUSALS_KEY,
};
use crate::clickhouse_schema::{
    clickhouse_schema_finding, ClickhouseSchema, CLICKHOUSE_SCHEMA_DRIFT,
};
use crate::clock_skew::{clock_findings, read_clocks, ClockReading, CLOCKS_CHECK};
use crate::custom_channels::{
    custom_channel_findings, read_custom_channels_that_are_on, CustomChannelFact,
    CUSTOM_CHANNELS_CHECK, CUSTOM_CHANNEL_FAILING,
};
use crate::datastore_failure::{Datastore, DatastoreFailure};
use crate::datastore_ping::{ping, ping_postgres, PingFailure};
use crate::datastore_versions::{datastore_version_findings, read_clickhouse_version, versions_of};
use crate::delivery_ledger::{
    facts as delivery_facts, notification_delivery_findings, DeliveryFacts, DeliveryLedger,
    NOTIFICATION_DELIVERY_CHECK, ON_CALL_PAGES_FAILING,
};
use crate::enterprise_license::{
    enterprise_license_findings, LicenseSource, ENTERPRISE_LICENSE_CHECK,
    ENTERPRISE_LICENSE_FINDING,
};
use crate::extended_channels::{
    extended_sending_channel_findings, ExtendedChannelFacts, ExtendedChannelSource,
    EXTENDED_SENDING_CHANNELS_CHECK, EXTENDED_SENDING_CHANNEL_FAILING,
};
use crate::global_probe_release::{
    global_probe_release_findings, read_global_probe_releases, release_since, ReplicaRelease,
    GLOBAL_PROBE_RELEASE,
};
use crate::global_probes_behind::{
    probe_behind_findings, run_by, BehindProbe, DevicePollCapacitySource, GLOBAL_PROBE_BEHIND,
    GLOBAL_PROBE_DEVICES_BEHIND,
};
use crate::global_probes_disconnected::{is_left_behind, monitors_of_probes};
use crate::health_catalogue::{
    catalogue, finding, format_bytes, format_time, unchecked, unchecked_finding, HealthAction,
    HealthFinding, HealthUnchecked, UncheckedReason, NOT_MADE_BY_THIS_RELEASE,
};
use crate::host_checks::{
    host_check_findings, host_checks_facts, host_checks_lines, read_host_checks, HostChecksReport,
    CLUSTER_CHECK, CLUSTER_CHECKS_OVERDUE, HOST_CHECK, HOST_CHECKS_CHECK, HOST_CHECKS_OVERDUE,
};
use crate::network_check::NetworkCheckStore;
use crate::network_page::network_findings;
use crate::own_work::{
    global_runner_findings, own_checks_finding, process_started_at, read_global_runners,
    read_own_check_runs, GLOBAL_RUNNERS_CHECK, OWN_CHECKS_CHECK, RUNNER_ALIVE_WINDOW,
};
use crate::postgres_health::{
    postgres_health_findings, read_postgres_health, read_postgres_health_outside_pool,
    stopped_by_disk_finding, PostgresHealthSettings, PostgresHealthSnapshot, POSTGRES_HEALTH_CHECK,
    POSTGRES_HEALTH_FINDINGS,
};
use crate::probe_behind::read_global_probes_behind;
use crate::probe_behind::BEHIND_ON_DEVICE_POLLS;
use crate::probe_fleet::{
    probe_fleet_findings, read_probe_fleet, FleetProbe, ReplicaDiagnostics, PROBE_FLEET_CHECK,
    PROBE_FLEET_FINDINGS,
};
use crate::probe_scheduling::PROBE_SCHEDULING_METRICS_KEY;
use crate::probe_work_refusals::{probe_work_findings, read_work_refusals, PROBE_WORK_REFUSED};
use crate::process_health::{process_findings, ProcessFleet, PROCESSES_CHECK, PROCESS_FINDINGS};
use crate::process_registry::{read_fleet, ProcessRegistryKeys};
use crate::read_replica::{read_replica_finding, POSTGRES_READ_REPLICA};
use crate::realtime_connections::{
    read_realtime_connections, realtime_connection_findings_behind, RealtimeConnections,
    RealtimeConnectionsKeys, REALTIME_CONNECTIONS_CHECK, REALTIME_CONNECTIONS_FINDINGS,
};
use crate::receiving_history::{
    read_receiving_history, receiving_findings, unchecked_receiving_finding, ReceivingHistory,
    RECEIVING_CHECK, RECEIVING_FINDINGS,
};
use crate::runtime_config::{
    read_key_check, runtime_config_findings, RuntimeConfigContext, RuntimeConfigFacts,
    RuntimeConfigRead, RUNTIME_CONFIG_CHECK,
};
use crate::scheduled_jobs::{
    scheduled_job_findings, ScheduledJobsRead, ScheduledJobsSource, ScheduledJobsUnread,
    SCHEDULED_JOBS_CHECK, SCHEDULED_JOBS_FINDINGS,
};
use crate::server_setup::{
    setup_findings, unreadable_of, with_scrubbed_reasons, ServerSetupSource,
    MASTER_ADMIN_WITHOUT_2FA, OUTAGE_NOTIFICATIONS_REACH_NOBODY, SERVER_SETUP_CHECK,
    SETUP_FINDING_PREFIX,
};
use crate::shared_visitor_addresses::{
    read_shared_visitor_addresses, shared_visitor_address_findings, SharedVisitorAddress,
    SHARED_VISITOR_ADDRESSES, SHARED_VISITOR_ADDRESSES_CHECK,
};
use crate::status_health::{
    judge_status_health, InstallationHealthFinding, InstallationHealthFindings,
    InstallationHealthLevel, StatusHealth,
};
use crate::telemetry_refusals::{
    read_telemetry_ingest_refusals, telemetry_refused_findings, TelemetryIngestRefusals,
    TelemetryIngestRefusalsFleet, TelemetryQueueValkeyMemory, TelemetryRefusalsKeys,
    TELEMETRY_REFUSALS_CHECK, TELEMETRY_REFUSALS_FINDINGS,
};
use crate::tls_certificates::{
    check_served_certificate, read_primary_host_tls_certificate_issues,
    served_certificate_findings, tls_certificate_findings, TlsCertificateSettings,
    TLS_CERTIFICATES_CHECK,
};
use crate::twilio_callbacks::{
    read_twilio_callbacks, twilio_callback_findings, TwilioCallbacks, TWILIO_CALLBACKS_CHECK,
    TWILIO_CALLBACKS_NOT_REACHING, TWILIO_CALLBACKS_REFUSED,
};
use crate::update_available::{update_available_finding, UpdateSource};
use crate::upgrade_health::{upgrade_finding, Upgrade, UPGRADE_IN_PROGRESS, UPGRADE_STUCK};
use crate::valkey_health::{
    read_valkey_health, valkey_health_findings, CounterWindow, ValkeyInfo, COUNTER_READINGS_KEY,
    DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT, VALKEY_HEALTH_CHECK, VALKEY_HEALTH_FINDINGS,
};
use crate::workspace_apps::{
    workspace_app_findings, WorkspaceAppFailureFact, WorkspaceAppSource, WORKSPACE_APPS_CHECK,
    WORKSPACE_APP_FAILING,
};

/// Alive window for global probes before considered disconnected (5 minutes).
pub const GLOBAL_PROBE_ALIVE_WINDOW_SECS: i64 = 300;
/// Cache key storing the latest `SelfHeartbeat:Send` attempt JSON.
pub const SELF_HEARTBEAT_CACHE_KEY: &str = "self-heartbeat-last-attempt";
/// The queue on-call paging runs on (`PAGING_QUEUE`).
pub const PAGING_QUEUE: &str = "WorkerCritical";
/// The queue notifications are sent from (`NOTIFICATIONS_QUEUE`).
pub const NOTIFICATIONS_QUEUE: &str = "WorkerNotifications";
/// The queues, the ones a stop hurts most first (`QUEUE_NAMING_ORDER`).
const QUEUE_PRIORITY_ORDER: &[&str] = &[
    PAGING_QUEUE,
    NOTIFICATIONS_QUEUE,
    "Worker",
    "RecordCreatedFollowUp",
    "MonitorIngest",
];

/// The audit log's queue (`AUDIT_LOG_WRITE_QUEUE_NAME`): its failed jobs hold
/// entries ClickHouse never stored, kept nowhere else.
const AUDIT_LOG_WRITE_QUEUE: &str = "AuditLogWrite";
/// Audit log entries ClickHouse did not store (`AuditLogEntriesNotStored`).
pub const AUDIT_LOG_ENTRIES_NOT_STORED: &str = "audit-log-entries-not-stored";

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
const QUEUE_VALKEY_CHECK: &str = "queue-valkey";

/// The queues whose workers OneUptime Health looks for: on-call paging, the
/// notifications, and the rest of the background work (`MONITORED_QUEUES`).
pub const MONITORED_QUEUES: [&str; 3] = [PAGING_QUEUE, NOTIFICATIONS_QUEUE, "Worker"];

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
    ("background-jobs-failing", "queue-job-failures"),
    ("no-queue-workers", "queue-workers"),
    ("scheduled-jobs-overdue", "queue-workers"),
    ("own-checks-not-running", OWN_CHECKS_CHECK),
    ("global-runner-silent", GLOBAL_RUNNERS_CHECK),
    (ENTERPRISE_LICENSE_FINDING, ENTERPRISE_LICENSE_CHECK),
    (ON_CALL_PAGES_FAILING, NOTIFICATION_DELIVERY_CHECK),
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
    // This release's server turns nothing off for NODE_TLS_REJECT_UNAUTHORIZED.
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
    /// More jobs than this waiting in one queue is a backlog (`QUEUE_BACKLOG_LIMIT`).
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

    /// What `other` found, after what these found.
    fn merge(&mut self, other: Self) {
        self.findings.extend(other.findings);
        for (check, reason) in other.not_run {
            self.not_run(check, reason);
        }
    }
}

/// What reading Valkey's `INFO` gave: it, and what its counters grew by lately.
type ValkeyRead = Result<(ValkeyInfo, Option<CounterWindow>), CacheError>;

/// What `read` answers within [`READ_DEADLINE`], or that it did not.
async fn within_deadline<T>(read: impl Future<Output = T>) -> Result<T, UncheckedReason> {
    tokio::time::timeout(READ_DEADLINE, read)
        .await
        .map_err(|_| UncheckedReason::TimedOut(READ_DEADLINE.as_secs()))
}

/// The first line of what failed, as a check that did not run says it.
fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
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

    /// Runs every check this release makes, and says the others did not run.
    pub async fn evaluate_detailed(&self) -> InstallationHealthReport {
        let mut checks = Checks::default();

        // The datastores, each asked within its deadline and all at once, as
        // Node's doctor pinged them: one that does not answer holds up none
        // of the others. PostgreSQL: every check but the other datastores'
        // reads it.
        let pg_start = Instant::now();
        let mut clickhouse_checks = Checks::default();
        let mut valkey_checks = Checks::default();
        let ((pg_ping, pg_latency_ms), clickhouse, valkey, read_replica) = tokio::join!(
            async {
                let ping = ping_postgres(&self.pool).await;
                (
                    ping,
                    u64::try_from(pg_start.elapsed().as_millis()).unwrap_or(0),
                )
            },
            self.check_clickhouse(&mut clickhouse_checks),
            self.check_valkey(&mut valkey_checks),
            // PostgreSQL's read replica, when there is one (Node's `postgres-read-replica`).
            async {
                match &self.read_replica {
                    Some(replica) => read_replica_finding(replica, self.install_kind).await,
                    None => None,
                }
            },
        );
        if let Some(found) = read_replica {
            checks.push(found);
        }
        // The last write PostgreSQL refused for its full disk, as a process
        // kept it in Valkey (#12766): read while Valkey answers.
        let disk_full_write = match self.cache.as_deref() {
            Some(cache) if valkey.reachable => {
                ou_db_pg::disk_full_writes::read(cache, &self.disk_full_write_key).await
            }
            _ => None,
        };
        // Every connection of OneUptime's pool in use while PostgreSQL answers
        // a connection of the check's own: PostgreSQL's health is read through
        // one such, as Node's doctor read it (#12767).
        let is_pool_full = matches!(pg_ping, Err(PingFailure::PoolFull { .. }));
        let postgres = match pg_ping {
            Ok(full_pool) => {
                // Full as the ping began and as it ended, its query waiting
                // for a connection while PostgreSQL answers (#12767, #15684).
                if let Some(full_pool) = full_pool {
                    checks.push(full_pool.finding(self.install_kind));
                }
                let active_connections = sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM pg_stat_activity WHERE datname = current_database()",
                )
                .fetch_one(&self.pool)
                .await
                .ok();
                let server_version = sqlx::query_scalar::<_, String>("SHOW server_version")
                    .fetch_one(&self.pool)
                    .await
                    .ok();
                PostgresHealthStatus {
                    reachable: true,
                    latency_ms: pg_latency_ms,
                    active_connections,
                    server_version,
                    error: None,
                }
            }
            Err(err) => {
                let admin_path = catalogue().admin_path("postgres");
                // Stopped by its full disk, once it refused a write for it.
                let stopped = stopped_by_disk_finding(
                    disk_full_write.as_ref(),
                    err.is_explained_by_disk(),
                    self.install_kind,
                );
                checks.push(stopped.unwrap_or_else(|| {
                    err.finding(Datastore::Postgres, admin_path, self.install_kind)
                }));
                PostgresHealthStatus {
                    reachable: false,
                    latency_ms: pg_latency_ms,
                    active_connections: None,
                    server_version: None,
                    error: Some(err.to_string()),
                }
            }
        };

        checks.merge(clickhouse_checks);
        checks.merge(valkey_checks);

        // Each within a deadline of its own, at once: none holds up the answer.
        // Each on the heap: held in this one future, they made it too large for
        // a thread's stack to build in a build without optimizations.
        let (
            valkey_health,
            postgres_health,
            clickhouse_health,
            receiving,
            own_checks,
            runners,
            scheduled_jobs,
            clocks,
            delivery,
            probe_fleet,
            shared_addresses,
            custom_channels,
            extended_channels,
            workspace_apps,
            twilio_callbacks,
            host_checks,
            processes,
            telemetry_refusals,
            realtime_connections,
            last_address_check,
            network_check,
            clickhouse_version,
            server_setup,
            insert_refusals,
        ) = tokio::join!(
            Box::pin(async {
                let cache = self.cache.as_ref()?;
                if !valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let read = read_valkey_health(cache.as_valkey()?, &self.valkey_readings_key);
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                if postgres.reachable {
                    return within_deadline(read_postgres_health(
                        &self.pool,
                        &self.postgres_health,
                    ))
                    .await;
                }
                if !is_pool_full {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                // The pool is full: its lock waits and long transactions are
                // named all the same, through a connection of the check's own.
                let read = read_postgres_health_outside_pool(&self.pool, &self.postgres_health);
                match within_deadline(read).await {
                    Ok(Ok(snapshot)) => Ok(snapshot),
                    // PostgreSQL turned that connection away: its finding says why.
                    Ok(Err(_)) => Err(UncheckedReason::DatastoreDown("postgres")),
                    Err(timed_out) => Err(timed_out),
                }
            }),
            Box::pin(async {
                let client = self.clickhouse.as_deref()?;
                if !clickhouse.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("clickhouse")));
                }
                let cache = self.cache.as_deref().filter(|_| valkey.reachable);
                let read = read_clickhouse_health(client, &self.clickhouse_cluster, cache);
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                if !postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_receiving_history(&self.pool, 1)).await
            }),
            Box::pin(async {
                let cache = self.cache.as_ref().filter(|_| valkey.reachable);
                Some(within_deadline(read_own_check_runs(cache?)).await)
            }),
            Box::pin(async {
                if !postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_global_runners(&self.pool, &self.server_products)).await
            }),
            Box::pin(async {
                let source = self.scheduled_jobs.as_ref()?;
                if !valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                Some(within_deadline(source.read(Utc::now())).await)
            }),
            Box::pin(read_clocks(
                postgres.reachable.then_some(&self.pool),
                self.clickhouse.as_deref().filter(|_| clickhouse.reachable),
                self.cache.as_deref().filter(|_| valkey.reachable),
            )),
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let ledger = DeliveryLedger::new(Arc::new(backend.clone()))
                    .with_prefix(&self.delivery_ledger_prefix);
                let now = Utc::now();
                let read = async {
                    ledger
                        .read_last_hour(now)
                        .await
                        .map(|minutes| delivery_facts(&minutes, now))
                };
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                if !valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let read = read_probe_fleet(&self.pool, backend, Utc::now());
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                if !postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_shared_visitor_addresses(&self.pool, Utc::now())).await
            }),
            Box::pin(async {
                if !postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_custom_channels_that_are_on(
                    &self.pool,
                    self.enterprise_features.as_ref(),
                ))
                .await
            }),
            Box::pin(async {
                let source = self.extended_channels.as_ref()?;
                if !postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                Some(within_deadline(source.channels()).await)
            }),
            Box::pin(async {
                let source = self.workspace_apps.as_ref()?;
                if !postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                Some(within_deadline(source.failures()).await)
            }),
            Box::pin(async {
                let cache = self.cache.as_deref()?;
                if !postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                if cache.as_valkey().is_some() && !valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                Some(within_deadline(read_twilio_callbacks(&self.pool, cache, Utc::now())).await)
            }),
            Box::pin(async {
                if !postgres.reachable {
                    return Err(UncheckedReason::DatastoreDown("postgres"));
                }
                within_deadline(read_host_checks(&self.pool)).await
            }),
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let now = Utc::now();
                // This process's own view, live, as the Node release's read took it.
                let own = crate::process_registry::running().map(|registry| registry.own_view(now));
                let read = read_fleet(
                    backend,
                    &self.process_registry_keys,
                    own,
                    now,
                    crate::health_catalogue::install_kind_name(self.install_kind),
                );
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let fleet = TelemetryIngestRefusalsFleet::new(Arc::new(backend.clone()))
                    .with_keys(self.telemetry_refusals_keys.clone());
                let read = async {
                    read_telemetry_ingest_refusals(
                        &fleet,
                        postgres.reachable.then_some(&self.pool),
                        self.telemetry_refused_from_percent,
                    )
                    .await
                    .map_err(|err| err.to_string())
                };
                Some(within_deadline(read).await)
            }),
            Box::pin(async {
                let backend = self.cache.as_deref()?.as_valkey()?;
                if !valkey.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("valkey")));
                }
                let read = async {
                    read_realtime_connections(backend, &self.realtime_connections_keys, Utc::now())
                        .await
                        .map_err(|err| err.to_string())
                };
                Some(within_deadline(read).await)
            }),
            // What the last address check found, while it is fresh (#12976): a
            // fact read beside the checks, within the deadline, and none when it
            // is not there (`addressCheckRead`).
            Box::pin(async {
                let store = self
                    .address_check
                    .clone()
                    .unwrap_or_else(|| AddressCheckStore::new(self.cache.clone()));
                within_deadline(store.read(Utc::now())).await.ok().flatten()
            }),
            // What the last Network check found (#12778): a fact read beside
            // the checks, within the deadline, and none when it is not there.
            Box::pin(async {
                let store = self
                    .network_check
                    .clone()
                    .unwrap_or_else(|| NetworkCheckStore::new(self.cache.clone()));
                within_deadline(store.read(Utc::now())).await.ok().flatten()
            }),
            // What ClickHouse says it runs (#12893): a fact read beside the
            // checks, within the deadline, and none when it does not say.
            Box::pin(async {
                let client = self
                    .clickhouse
                    .as_deref()
                    .filter(|_| clickhouse.reachable)?;
                within_deadline(read_clickhouse_version(client))
                    .await
                    .ok()
                    .flatten()
            }),
            // The server setup checklist, as `GET /global-config/setup-checklist`
            // answers it: every fact it reads is in PostgreSQL.
            Box::pin(async {
                let source = self.server_setup.as_ref()?;
                if !postgres.reachable {
                    return Some(Err(UncheckedReason::DatastoreDown("postgres")));
                }
                Some(within_deadline(source.checklist()).await)
            }),
            // The inserts ClickHouse refused, as the processes that made them
            // keep them (#12765): read while Valkey answers, whether ClickHouse
            // does or not, and none when they cannot be read.
            Box::pin(async {
                self.clickhouse.as_ref()?;
                let backend = self
                    .cache
                    .as_deref()?
                    .as_valkey()
                    .filter(|_| valkey.reachable)?;
                read_insert_refusals(backend, &self.insert_refusals_key, Utc::now())
                    .await
                    .ok()
            }),
        );
        let postgres_health = postgres_health.map(|snapshot| PostgresHealthSnapshot {
            disk_full_write: disk_full_write.clone(),
            ..snapshot
        });
        self.judge_postgres_health(&mut checks, postgres_health);
        self.judge_clickhouse_health(&mut checks, clickhouse_health);
        // The inserts ClickHouse refused of late, a finding a reason.
        for found in insert_refusal_findings(
            insert_refusals.as_deref().unwrap_or_default(),
            self.install_kind,
        ) {
            checks.push(found);
        }
        // The datastores' versions against those OneUptime runs on (#12893):
        // Valkey's from the INFO its health was read from.
        let valkey_version = match &valkey_health {
            Some(Ok(Ok((info, _)))) => info.valkey_version.clone(),
            _ => None,
        };
        let versions = versions_of(
            postgres.server_version.as_deref(),
            clickhouse_version.as_deref(),
            valkey_version.as_deref(),
            self.datastore_versions_read_on,
        );
        for found in datastore_version_findings(&versions, self.install_kind) {
            checks.push(found);
        }
        // Health's own reading of Valkey's memory, which the telemetry refusals read too.
        let own_valkey_memory = match &valkey_health {
            Some(Ok(Ok((info, _)))) => Some(TelemetryQueueValkeyMemory {
                used_memory_in_bytes: info.used_memory,
                max_memory_in_bytes: info.max_memory,
            }),
            _ => None,
        };
        self.judge_telemetry_refusals(
            &mut checks,
            telemetry_refusals,
            own_valkey_memory,
            valkey.reachable,
        );
        self.judge_realtime_connections(
            &mut checks,
            realtime_connections,
            last_address_check.and_then(|result| result.proxy),
        );
        // The hosts the last Network check could not reach (`networkFindings`).
        for found in network_findings(network_check.as_ref(), self.install_kind) {
            checks.push(found);
        }
        let unreachable: Vec<&str> = [
            (clickhouse.reachable, "ClickHouse"),
            (valkey.reachable, "Valkey"),
        ]
        .into_iter()
        .filter_map(|(reachable, name)| (!reachable).then_some(name))
        .collect();
        // Runners are silent by the time OneUptime was receiving, where that is known.
        let silent_before = match &receiving {
            Ok(Ok(history)) => history.silent_before(RUNNER_ALIVE_WINDOW),
            _ => Utc::now() - RUNNER_ALIVE_WINDOW,
        };
        let history = match &receiving {
            Ok(Ok(history)) => Some(history),
            _ => None,
        };
        self.judge_valkey_health(&mut checks, valkey_health, history);
        self.judge_receiving(&mut checks, receiving, &unreachable);
        match runners {
            Ok(Ok(runners)) => {
                for found in global_runner_findings(&runners, silent_before, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed(GLOBAL_RUNNERS_CHECK, err),
            Err(reason) => checks.not_run(GLOBAL_RUNNERS_CHECK, reason),
        }
        // What the global probes' checks judge each by (#12772, #12962): what
        // its copies reported, and since when this server's release runs here.
        let fleet_replicas: BTreeMap<String, Vec<ReplicaDiagnostics>> = match &probe_fleet {
            Some(Ok(Ok(fleet))) => fleet
                .iter()
                .map(|probe| (probe.probe_id.clone(), probe.replicas.clone()))
                .collect(),
            _ => BTreeMap::new(),
        };
        let server_release_since = match &processes {
            Some(Ok(Ok(fleet))) => release_since(&fleet.running, &self.app_version),
            _ => None,
        };
        self.judge_processes(&mut checks, processes);
        self.judge_delivery(&mut checks, delivery);
        self.judge_probe_fleet(&mut checks, probe_fleet);
        self.judge_shared_addresses(&mut checks, shared_addresses);
        self.judge_custom_channels(&mut checks, custom_channels);
        self.judge_extended_channels(&mut checks, extended_channels);
        self.judge_workspace_apps(&mut checks, workspace_apps);
        self.judge_server_setup(&mut checks, server_setup);
        self.judge_twilio_callbacks(&mut checks, twilio_callbacks);
        let host_checks = self.judge_host_checks(&mut checks, host_checks);
        match own_checks {
            Some(Ok(Ok(runs))) => {
                let late =
                    own_checks_finding(&runs, self.watching_since, Utc::now(), self.install_kind);
                if let Some(found) = late {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(OWN_CHECKS_CHECK, err),
            Some(Err(reason)) => checks.not_run(OWN_CHECKS_CHECK, reason),
            None if self.cache.is_some() => {
                checks.not_run(OWN_CHECKS_CHECK, UncheckedReason::DatastoreDown("valkey"));
            }
            None => checks.not_made(OWN_CHECKS_CHECK, "Valkey is not set up on this server"),
        }
        if postgres.reachable || clickhouse.reachable || valkey.reachable {
            self.judge_clocks(&mut checks, &clocks);
        } else {
            checks.not_run(CLOCKS_CHECK, UncheckedReason::DatastoreDown("postgres"));
        }

        let (migrations, queues, workers, probes) = if postgres.reachable {
            let (migrations, upgrade) = self.check_migrations(&mut checks).await;
            let queues = self.check_queues(&mut checks).await;
            self.judge_scheduled_jobs(&mut checks, scheduled_jobs, &queues);
            let workers = self.check_workers().await;
            let probes = self.check_probes(&mut checks, &fleet_replicas).await;
            self.check_probe_releases(&mut checks, &fleet_replicas, server_release_since)
                .await;
            self.check_version(&mut checks, upgrade.as_ref()).await;
            self.check_enterprise_license(&mut checks).await;
            (migrations, queues, workers, probes)
        } else {
            // Which queues a server works is not known: every job that does not run is said.
            self.judge_scheduled_jobs(&mut checks, scheduled_jobs, &QueueHealthStatus::default());
            for check in [
                "version",
                ENTERPRISE_LICENSE_CHECK,
                "migrations",
                "queues",
                "queue-workers",
                "queue-job-failures",
                "global-probes",
            ] {
                checks.not_run(check, UncheckedReason::DatastoreDown("postgres"));
            }
            (
                MigrationHealthStatus::default(),
                QueueHealthStatus::default(),
                WorkerHealthStatus::default(),
                ProbeFleetHealthStatus::default(),
            )
        };

        let self_heartbeat = self.check_self_heartbeat(&mut checks).await;
        self.check_tls_certificates(&mut checks, postgres.reachable)
            .await;
        self.check_runtime_config(&mut checks, postgres.reachable, probes.global_connected)
            .await;

        let Checks {
            mut findings,
            not_run,
        } = checks;
        findings.extend(
            not_run
                .iter()
                .filter_map(|(check, reason)| unchecked_finding(check, reason)),
        );
        // Every finding, worst first, as Node's `evaluate` answered: what to fix, then what is
        // worth a look, each level in the order its checks found them.
        findings.sort_by_key(|finding| finding.level.rank());
        let mut checked = Vec::new();
        let mut unchecked_checks = Vec::new();
        for entry in &catalogue().checks {
            let check = entry.check.as_str();
            if check == QUEUE_VALKEY_CHECK {
                continue;
            }
            match not_run.get(check) {
                Some(reason) => unchecked_checks.push(unchecked(check, reason)),
                None if CHECKS_MADE.contains(&check) => checked.push(check.to_string()),
                None => unchecked_checks.push(unchecked(
                    check,
                    &UncheckedReason::NotMade(NOT_MADE_BY_THIS_RELEASE.to_string()),
                )),
            }
        }

        let status_findings: Vec<InstallationHealthFinding> = findings
            .iter()
            .map(|f| InstallationHealthFinding {
                id: f.id.clone(),
                level: f.level,
            })
            .collect();
        let status_health = judge_status_health(&status_findings);
        let status = if findings
            .iter()
            .any(|f| f.level == InstallationHealthLevel::Fix)
        {
            OverallHealthStatus::Unhealthy
        } else if findings
            .iter()
            .any(|f| f.level == InstallationHealthLevel::Warn)
        {
            OverallHealthStatus::Degraded
        } else {
            OverallHealthStatus::Healthy
        };

        InstallationHealthReport {
            status,
            status_health,
            checked_at: Utc::now(),
            findings,
            checked,
            unchecked: unchecked_checks,
            postgres,
            clickhouse,
            valkey,
            migrations,
            queues,
            workers,
            probes,
            self_heartbeat,
            host_checks,
        }
    }

    /// What was read of Valkey's health. `receiving` tells a Valkey that
    /// restarted from one that started with OneUptime.
    fn judge_valkey_health(
        &self,
        checks: &mut Checks,
        read: Option<Result<ValkeyRead, UncheckedReason>>,
        receiving: Option<&ReceivingHistory>,
    ) {
        match read {
            Some(Ok(Ok((info, window)))) => {
                for found in valkey_health_findings(
                    &info,
                    window,
                    self.telemetry_refused_from_percent,
                    receiving,
                    self.install_kind,
                ) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(VALKEY_HEALTH_CHECK, err),
            Some(Err(reason)) => checks.not_run(VALKEY_HEALTH_CHECK, reason),
            None => checks.not_made(VALKEY_HEALTH_CHECK, "Valkey is not set up on this server"),
        }
    }

    /// What was read of PostgreSQL's health, and what could not be.
    fn judge_postgres_health(
        &self,
        checks: &mut Checks,
        read: Result<PostgresHealthSnapshot, UncheckedReason>,
    ) {
        match read {
            Ok(snapshot) => {
                for found in
                    postgres_health_findings(&snapshot, &self.postgres_health, self.install_kind)
                {
                    checks.push(found);
                }
                if !snapshot.unread.is_empty() {
                    checks.failed(POSTGRES_HEALTH_CHECK, snapshot.unread.join("; "));
                }
            }
            Err(reason) => checks.not_run(POSTGRES_HEALTH_CHECK, reason),
        }
    }

    /// What was read of ClickHouse's health, and what could not be.
    fn judge_clickhouse_health(
        &self,
        checks: &mut Checks,
        read: Option<Result<ClickhouseHealthSnapshot, UncheckedReason>>,
    ) {
        match read {
            Some(Ok(snapshot)) => {
                for found in clickhouse_health_findings(&snapshot, self.install_kind) {
                    checks.push(found);
                }
                if !snapshot.unread.is_empty() {
                    checks.failed(CLICKHOUSE_HEALTH_CHECK, snapshot.unread.join("; "));
                }
            }
            Some(Err(reason)) => checks.not_run(CLICKHOUSE_HEALTH_CHECK, reason),
            None => checks.not_made(
                CLICKHOUSE_HEALTH_CHECK,
                "ClickHouse is not set up on this server",
            ),
        }
    }

    /// When OneUptime was not receiving in the last day, and the telemetry
    /// it lost: a record that could not be read is a finding, as neither was
    /// looked at.
    fn judge_receiving(
        &self,
        checks: &mut Checks,
        read: Result<Result<ReceivingHistory, sqlx::Error>, UncheckedReason>,
        unreachable: &[&str],
    ) {
        match read {
            Ok(Ok(history)) => {
                for found in receiving_findings(&history, unreachable, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => {
                tracing::error!(error = %err, "OneUptime Health could not read when OneUptime was not receiving.");
                checks.push(unchecked_receiving_finding(self.install_kind));
                checks.not_run(
                    RECEIVING_CHECK,
                    UncheckedReason::NotMade(first_line(&err.to_string())),
                );
            }
            Err(reason) => checks.not_run(RECEIVING_CHECK, reason),
        }
    }

    /// The scheduled jobs that do not run, keep failing or are skipped, but
    /// those of a queue nothing works, whose own finding says so.
    fn judge_scheduled_jobs(
        &self,
        checks: &mut Checks,
        read: Option<Result<Result<ScheduledJobsRead, ScheduledJobsUnread>, UncheckedReason>>,
        queues: &QueueHealthStatus,
    ) {
        match read {
            Some(Ok(Ok(jobs))) => {
                let stalled: Vec<String> = queues
                    .by_queue
                    .iter()
                    .filter(|(_, queue)| {
                        queue.workers == Some(0) || queue.overdue.is_some_and(|overdue| overdue > 0)
                    })
                    .map(|(name, _)| name.clone())
                    .collect();
                for found in scheduled_job_findings(&jobs, &stalled, Utc::now(), self.install_kind)
                {
                    checks.push(found);
                }
            }
            Some(Ok(Err(ScheduledJobsUnread::RecordsUnreadable(err)))) => {
                checks.failed(SCHEDULED_JOBS_CHECK, err);
            }
            Some(Ok(Err(ScheduledJobsUnread::NoJobsHere))) | None => {
                checks.not_made(
                    SCHEDULED_JOBS_CHECK,
                    "the server that checked does not run the background jobs",
                );
            }
            Some(Err(reason)) => checks.not_run(SCHEDULED_JOBS_CHECK, reason),
        }
    }

    /// The clocks that were read, beside this app's.
    fn judge_clocks(&self, checks: &mut Checks, readings: &[ClockReading]) {
        for found in clock_findings(readings, self.install_kind) {
            checks.push(found);
        }
    }

    /// The heartbeat URL that did not take the last heartbeat
    /// (`selfHeartbeatFindings`): worth a look.
    async fn check_self_heartbeat(
        &self,
        checks: &mut Checks,
    ) -> Option<InstallationHealthSelfHeartbeat> {
        let host = self.self_heartbeat_host.as_ref()?;
        let last_attempt = match self.cache.as_ref() {
            Some(cache) => match cache.get(SELF_HEARTBEAT_CACHE_KEY).await {
                Ok(raw) => raw.and_then(|raw| parse_self_heartbeat_attempt(&raw)),
                Err(err) => {
                    checks.failed("self-heartbeat", err);
                    None
                }
            },
            None => None,
        };
        if let Some(attempt) = last_attempt
            .as_ref()
            .filter(|a| !is_self_heartbeat_taken(a))
        {
            let catalogue = catalogue();
            let mut built = finding(
                "self-heartbeat-not-taken",
                InstallationHealthLevel::Warn,
                self.install_kind,
            )
            .guide_path(if self.install_kind == InstallKind::Kubernetes {
                catalogue.guide("selfHeartbeatOnKubernetes")
            } else {
                catalogue.guide("selfHeartbeat")
            });
            if let Some(code) = attempt.status_code {
                built = built
                    .words(catalogue.sentence("selfHeartbeatRefused"))
                    .value("status", code.to_string());
            }
            if let Some(at) = DateTime::parse_from_rfc3339(&attempt.at)
                .ok()
                .map(|at| at.with_timezone(&Utc))
            {
                built = built.time("time", at);
            }
            checks.push(built.build());
        }
        Some(InstallationHealthSelfHeartbeat {
            host: host.clone(),
            last_attempt,
        })
    }

    /// ClickHouse, and its fullest disk when it is short of room (`diskFindings`).
    async fn check_clickhouse(&self, checks: &mut Checks) -> ClickHouseHealthStatus {
        let Some(ref ch) = self.clickhouse else {
            for check in ["clickhouse", "clickhouse-disk"] {
                checks.not_made(check, "ClickHouse is not set up on this server");
            }
            return ClickHouseHealthStatus {
                configured: false,
                reachable: false,
                latency_ms: None,
                disks: Vec::new(),
                error: None,
            };
        };

        let start = Instant::now();
        // A query, as OneUptime's own are: `/ping` answers whatever the password.
        match ping(ch.execute("SELECT 1"), DatastoreFailure::of_clickhouse).await {
            Ok(_) => {
                let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                let mut disks = Vec::new();
                #[derive(Deserialize)]
                struct DiskRow {
                    name: String,
                    #[serde(default)]
                    free_space: serde_json::Value,
                    #[serde(default)]
                    total_space: serde_json::Value,
                }
                let parse_u64 = |v: &serde_json::Value| -> u64 {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                        .unwrap_or(0)
                };
                match ch
                    .query_json_rows::<DiskRow>(
                        "SELECT name, free_space, total_space FROM system.disks",
                    )
                    .await
                {
                    Ok(rows) => {
                        for row in rows {
                            let free = parse_u64(&row.free_space);
                            let total = parse_u64(&row.total_space);
                            let used_percent = if total > 0 {
                                ((total.saturating_sub(free) as f64) / (total as f64)) * 100.0
                            } else {
                                0.0
                            };
                            disks.push(ClickHouseDiskStatus {
                                name: row.name,
                                free_bytes: free,
                                total_bytes: total,
                                used_percent: (used_percent * 10.0).round() / 10.0,
                            });
                        }
                        let found = self.disk_findings(ch, &disks).await;
                        // Their fix is offered when automatic pruning is off.
                        let is_pruning_off =
                            !found.is_empty() && self.is_clickhouse_pruning_off().await;
                        for mut found in found {
                            if is_pruning_off {
                                found.action = Some(HealthAction::new(
                                    "enable-clickhouse-pruning",
                                    std::collections::BTreeMap::new(),
                                ));
                            }
                            checks.push(found);
                        }
                    }
                    Err(err) => checks.failed("clickhouse-disk", err),
                }
                ClickHouseHealthStatus {
                    configured: true,
                    reachable: true,
                    latency_ms: Some(latency_ms),
                    disks,
                    error: None,
                }
            }
            Err(err) => {
                let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(0);
                let admin_path = catalogue().admin_path("clickhouse");
                checks.push(err.finding(Datastore::ClickHouse, admin_path, self.install_kind));
                checks.not_run(
                    "clickhouse-disk",
                    UncheckedReason::DatastoreDown("clickhouse"),
                );
                ClickHouseHealthStatus {
                    configured: true,
                    reachable: false,
                    latency_ms: Some(latency_ms),
                    disks: Vec::new(),
                    error: Some(err.to_string()),
                }
            }
        }
    }

    /// Whether automatic pruning of ClickHouse is off, as the server's
    /// settings say (`isClickhousePruningOn`): not when they cannot be read.
    async fn is_clickhouse_pruning_off(&self) -> bool {
        sqlx::query_scalar::<_, Option<bool>>(
            r#"SELECT "clickhouseDataPruningEnabled" FROM "GlobalConfig"
               WHERE "deletedAt" IS NULL LIMIT 1"#,
        )
        .fetch_optional(&self.pool)
        .await
        .is_ok_and(|enabled| enabled.flatten() != Some(true))
    }

    /// The fullest disk, when less of it is free than the limits allow.
    /// ClickHouse's disks (`diskFindings`): the fullest, when it is short of
    /// room, and the one that fills soonest, within two weeks (#12799) - one
    /// finding a disk, the forecast's when it names the fullest. Every
    /// replica's disks that answer, named by their node, where they can be
    /// read; else the disks of the replica asked.
    async fn disk_findings(
        &self,
        client: &ClickHouseClient,
        local: &[ClickHouseDiskStatus],
    ) -> Vec<HealthFinding> {
        let now = Utc::now();
        let (readings, forecast_reads) = tokio::join!(
            within_deadline(crate::instance_capacity_read::read_clickhouse_disks(
                client,
                &self.clickhouse_cluster,
            )),
            within_deadline(
                crate::clickhouse_growth::read_clickhouse_disk_forecast_reads(
                    client,
                    &self.clickhouse_cluster,
                    Some(&self.pool),
                    now,
                    Some(crate::clickhouse_growth::CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT),
                )
            ),
        );
        let disk_pairs: Vec<(
            ClickHouseDiskStatus,
            crate::clickhouse_growth::ClickhouseDiskForecastInput,
        )> = match readings.ok().flatten() {
            Some(readings) if !readings.is_empty() => readings
                .into_iter()
                .filter(|reading| reading.total_bytes > 0.0 && reading.used_bytes >= 0.0)
                .map(|reading| {
                    let total = reading.total_bytes as u64;
                    let used_f = reading.used_bytes.min(reading.total_bytes);
                    let used = used_f as u64;
                    let status = ClickHouseDiskStatus {
                        name: crate::instance_capacity::clickhouse_disk_scope(
                            &reading.host,
                            &reading.disk_name,
                        ),
                        free_bytes: total.saturating_sub(used),
                        total_bytes: total,
                        used_percent: used as f64 / total as f64 * 100.0,
                    };
                    let input = crate::clickhouse_growth::ClickhouseDiskForecastInput {
                        host: reading.host,
                        disk_name: reading.disk_name,
                        used_in_bytes: used_f,
                        total_in_bytes: reading.total_bytes,
                    };
                    (status, input)
                })
                .collect(),
            _ => local
                .iter()
                .map(|disk| {
                    let (host, disk_name) = match disk.name.rsplit_once(' ') {
                        Some((h, d)) => (h.to_string(), d.to_string()),
                        None => (String::new(), disk.name.clone()),
                    };
                    let used_f = disk.total_bytes.saturating_sub(disk.free_bytes) as f64;
                    let input = crate::clickhouse_growth::ClickhouseDiskForecastInput {
                        host,
                        disk_name,
                        used_in_bytes: used_f,
                        total_in_bytes: disk.total_bytes as f64,
                    };
                    (disk.clone(), input)
                })
                .collect(),
        };
        let disks: Vec<ClickHouseDiskStatus> = disk_pairs
            .iter()
            .map(|(status, _)| status.clone())
            .collect();
        let reads = forecast_reads.unwrap_or_default();
        let forecast =
            crate::clickhouse_disk_forecast::soonest_to_fill_from_reads(&disk_pairs, &reads, now)
                .map(|soonest| {
                    crate::clickhouse_disk_forecast::forecast_finding(
                        &soonest,
                        self.thresholds.disk_fix_free_percent,
                        self.install_kind,
                    )
                });
        let mut found = Vec::new();
        if let Some(fullest) = self.fullest_disk_finding(&disks) {
            let is_forecast = forecast
                .as_ref()
                .is_some_and(|forecast| forecast.values.get("disk") == fullest.values.get("disk"));
            if !is_forecast {
                found.push(fullest);
            }
        }
        found.extend(forecast);
        found
    }

    fn fullest_disk_finding(&self, disks: &[ClickHouseDiskStatus]) -> Option<HealthFinding> {
        let (disk, free_percent) = disks
            .iter()
            .filter(|disk| disk.total_bytes > 0)
            .map(|disk| {
                let free_percent = (disk.free_bytes as f64 / disk.total_bytes as f64) * 100.0;
                (disk, free_percent)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        if free_percent >= self.thresholds.disk_warn_free_percent {
            return None;
        }
        let level = if free_percent < self.thresholds.disk_fix_free_percent {
            InstallationHealthLevel::Fix
        } else {
            InstallationHealthLevel::Warn
        };
        Some(
            finding("clickhouse-disk", level, self.install_kind)
                .fix(&catalogue().clickhouse_disk_fix_of(self.install_kind))
                .value("disk", disk.name.clone())
                .value("free", format_bytes(disk.free_bytes))
                .value("total", format_bytes(disk.total_bytes))
                .admin_path(catalogue().admin_path("clickhouse"))
                .build(),
        )
    }

    /// Valkey, which live updates and the caches read.
    async fn check_valkey(&self, checks: &mut Checks) -> ValkeyHealthStatus {
        let Some(ref cache) = self.cache else {
            checks.not_made("valkey", "Valkey is not set up on this server");
            return ValkeyHealthStatus {
                configured: false,
                reachable: false,
                latency_ms: None,
                error: None,
            };
        };

        let start = Instant::now();
        match ping(
            cache.get("ou-admin:health-ping"),
            DatastoreFailure::of_valkey,
        )
        .await
        {
            Ok(_) => ValkeyHealthStatus {
                configured: true,
                reachable: true,
                latency_ms: Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(0)),
                error: None,
            },
            Err(err) => {
                let admin_path = catalogue().admin_path("redis");
                checks.push(err.finding(Datastore::Valkey, admin_path, self.install_kind));
                ValkeyHealthStatus {
                    configured: true,
                    reachable: false,
                    latency_ms: Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(0)),
                    error: Some(err.to_string()),
                }
            }
        }
    }

    /// The migrations, as the Migrations page reads them
    /// (`getInstallationHealthFacts`' migrations): those this release holds
    /// that the database has not applied - its schema and data migrations -
    /// and, when one of them failed, its latest failure (`migrationFindings`);
    /// a startup migration that failed (`startupMigrationFindings`); and those
    /// the database has that this release does not know - a newer release
    /// migrated it (`databaseAheadFindings`). Where this server applies the
    /// migrations as it starts, a pending or failed one offers to run them
    /// again (`InstallationHealthFindingActions`).
    /// The migrations (`migrationFindings`, `upgradeFindings`,
    /// `clickhouseSchemaFindings`, `startupMigrationFindings`,
    /// `databaseAheadFindings`), and the upgrade to a newer release that has
    /// not finished, which the version check reads too.
    async fn check_migrations(
        &self,
        checks: &mut Checks,
    ) -> (MigrationHealthStatus, Option<Upgrade>) {
        let last_migrated_version: Option<String> = sqlx::query_scalar(
            r#"
            SELECT "lastMigratedVersion"
            FROM "GlobalConfig"
            WHERE "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            LIMIT 1
            "#,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let applied: Result<Vec<(String, Option<i64>)>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "name", "timestamp"::bigint FROM "migrations" ORDER BY "id" ASC"#,
        )
        .fetch_all(&self.pool)
        .await;
        let own_count: u64 =
            sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "ou_schema_migrations""#)
                .fetch_one(&self.pool)
                .await
                .ok()
                .and_then(|count| u64::try_from(count).ok())
                .unwrap_or(0);

        let applied = match applied {
            Ok(applied) => applied,
            Err(err) => {
                checks.failed("migrations", err);
                let status = MigrationHealthStatus {
                    last_migrated_version,
                    ..MigrationHealthStatus::default()
                };
                return (status, None);
            }
        };
        let status = MigrationHealthStatus {
            table_present: true,
            applied_count: u64::try_from(applied.len())
                .unwrap_or(0)
                .saturating_add(own_count),
            latest_migration: applied.last().map(|(name, _)| name.clone()),
            last_migrated_version,
        };

        let Some(shipped) = self.known_migrations.as_ref() else {
            checks.failed(
                "migrations",
                "this server was not told which migrations its release holds",
            );
            return (status, None);
        };
        let records = crate::migration_status::MigrationRecords::read(&self.pool).await;
        let answer = crate::migration_status::migration_status(
            &self.app_version,
            &shipped.schema,
            &shipped.data,
            records,
            Utc::now(),
        );
        let facts = MigrationFacts::read(&answer);
        for reason in &facts.unread {
            checks.failed("migrations", reason);
        }
        for finding in self.migration_findings(&facts) {
            checks.push(finding);
        }
        (status, facts.upgrade)
    }

    /// The findings of the migrations `facts` (`migrationFindings`,
    /// `startupMigrationFindings`, `databaseAheadFindings`).
    fn migration_findings(&self, facts: &MigrationFacts) -> Vec<HealthFinding> {
        let catalogue = catalogue();
        let mut findings = Vec::new();
        // The fix runs them again on this install: the migrate Job's, on Kubernetes (#12889).
        let fix_on = &self.migration_fix_on;
        let rerun = self
            .applies_migrations
            .then(|| HealthAction::new("rerun-pending-migrations", BTreeMap::new()));
        if facts.pending > 0 {
            let built = match &facts.failure {
                Some(failure) => finding(
                    "migration-failed",
                    InstallationHealthLevel::Fix,
                    fix_on.install_kind.unwrap_or(self.install_kind),
                )
                .value("name", failure.name.clone())
                .value(
                    "time",
                    failure
                        .at
                        .map_or_else(|| UNKNOWN_DATE.to_string(), format_time),
                )
                .value("reason", failure.reason.clone()),
                None => finding(
                    "migrations-pending",
                    InstallationHealthLevel::Warn,
                    fix_on.install_kind.unwrap_or(self.install_kind),
                )
                .value("count", facts.pending.to_string()),
            };
            let mut built = fix_on
                .values
                .iter()
                .fold(built, |built, (key, value)| built.value(key, value.clone()))
                .admin_path(catalogue.admin_path("migrations"))
                .guide_path(catalogue.guide("runMigrationsAgain"));
            if let Some(rerun) = rerun.clone() {
                built = built.action(rerun);
            }
            findings.push(built.build());
        }
        // An upgrade to a newer release that has not finished (#12883).
        if let Some(upgrade) = &facts.upgrade {
            findings.push(upgrade_finding(
                upgrade,
                &self.app_version,
                self.install_kind,
                fix_on,
            ));
        }
        // What the latest ClickHouse schema sync could not do (#12891).
        if let Some(found) = facts
            .clickhouse_schema
            .as_ref()
            .and_then(|schema| clickhouse_schema_finding(schema, self.install_kind))
        {
            findings.push(found);
        }
        if let Some(failure) = &facts.startup_failure {
            let built = finding(
                "startup-migration-failed",
                InstallationHealthLevel::Fix,
                self.install_kind,
            )
            .value("name", failure.name.clone())
            .value("reason", failure.reason.clone());
            let built = match failure.at {
                Some(at) => built.time("time", at),
                None => built.value("time", UNKNOWN_DATE),
            };
            findings.push(built.admin_path(catalogue.admin_path("migrations")).build());
        }
        if let Some(ahead) = &facts.ahead {
            let mut built = finding(
                "database-newer-than-app",
                InstallationHealthLevel::Warn,
                self.install_kind,
            )
            .plural("migrations", catalogue.plural("migrations", ahead.count))
            .admin_path(catalogue.admin_path("migrations"))
            .guide_path(catalogue.guide("upgrading"));
            if let Some((version, at)) = &ahead.migrated_by {
                built = built
                    .words(catalogue.sentence("databaseMigratedBy"))
                    .value("version", version.clone())
                    .time("time", *at);
            }
            findings.push(built.build());
        }
        findings
    }

    /// The TLS certificates (`tlsCertificateFindings`,
    /// `servedCertificateFindings`): HOST's certificate OneUptime orders,
    /// read while PostgreSQL answers, and the certificate people get at
    /// HOST, read from this server, which asks no datastore.
    async fn check_tls_certificates(&self, checks: &mut Checks, is_postgres_reachable: bool) {
        let Some(settings) = &self.tls_certificates else {
            checks.not_run(
                TLS_CERTIFICATES_CHECK,
                UncheckedReason::NotMade(NOT_MADE_BY_THIS_RELEASE.to_string()),
            );
            return;
        };
        let now = Utc::now();
        let issues = if is_postgres_reachable {
            match read_primary_host_tls_certificate_issues(
                &self.pool,
                self.cache.as_deref(),
                settings,
                now,
            )
            .await
            {
                Ok(issues) => issues,
                Err(err) => {
                    checks.failed(TLS_CERTIFICATES_CHECK, err);
                    Vec::new()
                }
            }
        } else {
            checks.not_run(
                TLS_CERTIFICATES_CHECK,
                UncheckedReason::DatastoreDown("postgres"),
            );
            Vec::new()
        };
        let served = check_served_certificate(settings, now, false).await;
        for found in tls_certificate_findings(&issues, self.install_kind) {
            checks.push(found);
        }
        for found in served_certificate_findings(served.as_ref(), &issues, self.install_kind) {
            checks.push(found);
        }
    }

    /// This process's own settings (`runtimeConfigFindings`): the key check
    /// read while PostgreSQL answers, the files its settings name read now.
    async fn check_runtime_config(
        &self,
        checks: &mut Checks,
        is_postgres_connected: bool,
        global_probes_reporting: u64,
    ) {
        let Some((facts, encryption)) = &self.runtime_config else {
            checks.not_run(
                RUNTIME_CONFIG_CHECK,
                UncheckedReason::NotMade(NOT_MADE_BY_THIS_RELEASE.to_string()),
            );
            return;
        };
        let key_check = if is_postgres_connected {
            read_key_check(&self.pool, encryption).await
        } else {
            "unknown"
        };
        let is_probes_step_skipped = is_postgres_connected
            && global_probes_reporting == 0
            && self.is_probes_step_skipped().await;
        let read = RuntimeConfigRead::read_files(facts.clone(), key_check, Utc::now());
        for found in runtime_config_findings(
            &read,
            &RuntimeConfigContext {
                install_kind: self.install_kind,
                is_postgres_connected,
                is_probes_step_skipped,
                is_encryption_secret_rotating: encryption.previous.is_some(),
            },
        ) {
            checks.push(found);
        }
    }

    /// Whether an admin chose to do without global probes: the setup
    /// checklist's Probes step marked not needed (`isProbesStepSkipped`).
    async fn is_probes_step_skipped(&self) -> bool {
        let choices: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "serverSetupChoices" FROM "GlobalConfig"
               WHERE "deletedAt" IS NULL ORDER BY "createdAt" ASC LIMIT 1"#,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        choices
            .flatten()
            .is_some_and(|choices| choices["choices"]["probes"]["kind"] == "skipped")
    }

    /// The on-call pages of the last hour (`notification-delivery`, the Node
    /// release's `notificationDeliveryFindings`): as each process counted
    /// them in Valkey. Not made where the server has no Valkey.
    fn judge_delivery(
        &self,
        checks: &mut Checks,
        delivery: Option<Result<Result<DeliveryFacts, String>, UncheckedReason>>,
    ) {
        match delivery {
            Some(Ok(Ok(facts))) => {
                for found in notification_delivery_findings(&facts, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(NOTIFICATION_DELIVERY_CHECK, err),
            Some(Err(reason)) => checks.not_run(NOTIFICATION_DELIVERY_CHECK, reason),
            None if self
                .cache
                .as_deref()
                .and_then(|cache| cache.as_valkey())
                .is_some() =>
            {
                checks.not_run(
                    NOTIFICATION_DELIVERY_CHECK,
                    UncheckedReason::DatastoreDown("valkey"),
                );
            }
            None => checks.not_made(
                NOTIFICATION_DELIVERY_CHECK,
                "Valkey is not set up on this server",
            ),
        }
    }

    /// The telemetry OneUptime refuses now (`telemetry-refusals`, the Node
    /// release's `telemetryRefusedFindings`): every project's, or one
    /// project's signal, as the processes that take telemetry wrote it, and
    /// every project's as Health's own reading of Valkey's memory shows. What
    /// the processes wrote that could not be read is said. Not made where the
    /// server has no Valkey.
    fn judge_telemetry_refusals(
        &self,
        checks: &mut Checks,
        read: Option<Result<Result<TelemetryIngestRefusals, String>, UncheckedReason>>,
        own: Option<TelemetryQueueValkeyMemory>,
        is_valkey_reachable: bool,
    ) {
        let refusals = match read {
            Some(Ok(Ok(refusals))) => refusals,
            Some(Ok(Err(err))) => {
                let unread = TelemetryIngestRefusals::unread(self.telemetry_refused_from_percent);
                for found in telemetry_refused_findings(
                    Some(&unread),
                    own,
                    is_valkey_reachable,
                    self.install_kind,
                ) {
                    checks.push(found);
                }
                checks.not_run(
                    TELEMETRY_REFUSALS_CHECK,
                    UncheckedReason::NotMade(first_line(&err)),
                );
                return;
            }
            Some(Err(reason)) => {
                checks.not_run(TELEMETRY_REFUSALS_CHECK, reason);
                return;
            }
            None => {
                checks.not_made(
                    TELEMETRY_REFUSALS_CHECK,
                    "Valkey is not set up on this server",
                );
                return;
            }
        };
        for found in
            telemetry_refused_findings(Some(&refusals), own, is_valkey_reachable, self.install_kind)
        {
            checks.push(found);
        }
    }

    /// The live updates connections (`realtime-connections`, the Node
    /// release's `realtimeConnectionFindings` and
    /// `liveUpdatesLongPollingFindings`): those the App servers refused in
    /// the last hour, and which way the ones they took connected in the last
    /// day, counted in Valkey. Not made where the server has no Valkey.
    fn judge_realtime_connections(
        &self,
        checks: &mut Checks,
        read: Option<Result<Result<RealtimeConnections, String>, UncheckedReason>>,
        proxy: Option<AddressCheckProxy>,
    ) {
        match read {
            Some(Ok(Ok(connections))) => {
                for found in
                    realtime_connection_findings_behind(&connections, self.install_kind, proxy)
                {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(REALTIME_CONNECTIONS_CHECK, err),
            Some(Err(reason)) => checks.not_run(REALTIME_CONNECTIONS_CHECK, reason),
            None => checks.not_made(
                REALTIME_CONNECTIONS_CHECK,
                "Valkey is not set up on this server",
            ),
        }
    }

    /// Twilio's callbacks (`twilio-callbacks`, the Node release's
    /// `twilioCallbackFindings`): refused, or not arriving. Not made without
    /// the cache the refusals are counted in.
    fn judge_twilio_callbacks(
        &self,
        checks: &mut Checks,
        callbacks: Option<Result<Result<TwilioCallbacks, String>, UncheckedReason>>,
    ) {
        match callbacks {
            Some(Ok(Ok(callbacks))) => {
                for found in twilio_callback_findings(&callbacks, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(TWILIO_CALLBACKS_CHECK, err),
            Some(Err(reason)) => checks.not_run(TWILIO_CALLBACKS_CHECK, reason),
            None => checks.not_made(
                TWILIO_CALLBACKS_CHECK,
                "this process has no cache to read Twilio's callbacks from",
            ),
        }
    }

    /// What the scheduled doctors reported from the host and the cluster (`host-checks`, the
    /// Node release's `hostCheckFindings`, #12820), and the card's lines of the reports it says.
    fn judge_host_checks(
        &self,
        checks: &mut Checks,
        reports: Result<Result<Vec<HostChecksReport>, String>, UncheckedReason>,
    ) -> Option<Value> {
        match reports {
            Ok(Ok(reports)) => {
                let facts = host_checks_facts(&reports, Utc::now());
                for found in host_check_findings(&facts, self.install_kind) {
                    checks.push(found);
                }
                (!facts.is_empty()).then(|| host_checks_lines(&facts))
            }
            Ok(Err(err)) => {
                checks.failed(HOST_CHECKS_CHECK, err);
                None
            }
            Err(reason) => {
                checks.not_run(HOST_CHECKS_CHECK, reason);
                None
            }
        }
    }

    /// The server's WhatsApp and Telegram (`extended-sending-channels`, the
    /// Node release's `extendedSendingChannelFindings`). Not made without a
    /// reader of where they stand.
    fn judge_extended_channels(
        &self,
        checks: &mut Checks,
        channels: Option<Result<Result<Vec<ExtendedChannelFacts>, String>, UncheckedReason>>,
    ) {
        match channels {
            Some(Ok(Ok(channels))) => {
                for found in extended_sending_channel_findings(&channels, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(EXTENDED_SENDING_CHANNELS_CHECK, err),
            Some(Err(reason)) => checks.not_run(EXTENDED_SENDING_CHANNELS_CHECK, reason),
            None => checks.not_made(
                EXTENDED_SENDING_CHANNELS_CHECK,
                "this process reads no state of the server's WhatsApp and Telegram",
            ),
        }
    }

    /// The server's Slack and Microsoft Teams apps (`workspace-apps`, the Node
    /// release's `workspaceAppFindings`): each problem of each that fails.
    fn judge_workspace_apps(
        &self,
        checks: &mut Checks,
        apps: Option<Result<Result<Vec<WorkspaceAppFailureFact>, String>, UncheckedReason>>,
    ) {
        match apps {
            Some(Ok(Ok(failures))) => {
                for found in workspace_app_findings(&failures, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(WORKSPACE_APPS_CHECK, err),
            Some(Err(reason)) => checks.not_run(WORKSPACE_APPS_CHECK, reason),
            None => checks.not_made(
                WORKSPACE_APPS_CHECK,
                "this process reads no state of the server's Slack and Microsoft Teams apps",
            ),
        }
    }

    /// The server setup checklist's open steps (`server-setup`, the Node
    /// release's `setupFindings`), what each provider said scrubbed of
    /// anything that looks like a secret. A fact the checklist could not read
    /// leaves the check said as not all made, with its findings
    /// (`couldNotRead`).
    fn judge_server_setup(
        &self,
        checks: &mut Checks,
        setup: Option<Result<Result<Value, String>, UncheckedReason>>,
    ) {
        match setup {
            Some(Ok(Ok(answer))) => {
                let answer = with_scrubbed_reasons(answer);
                if let Some(unread) = unreadable_of(&answer) {
                    checks.failed(SERVER_SETUP_CHECK, unread);
                }
                for found in setup_findings(&answer, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(SERVER_SETUP_CHECK, err),
            Some(Err(reason)) => checks.not_run(SERVER_SETUP_CHECK, reason),
            None => checks.not_made(
                SERVER_SETUP_CHECK,
                "this process reads no server setup checklist",
            ),
        }
    }

    /// The custom notification channels that are on (`custom-channels`, the
    /// Node release's `customChannelFindings`): each whose pages fail. None
    /// while custom channels are not active: nothing is sent to them then.
    fn judge_custom_channels(
        &self,
        checks: &mut Checks,
        channels: Result<Result<Option<Vec<CustomChannelFact>>, String>, UncheckedReason>,
    ) {
        match channels {
            Ok(Ok(channels)) => {
                let channels = channels.unwrap_or_default();
                for found in custom_channel_findings(&channels, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed(CUSTOM_CHANNELS_CHECK, err),
            Err(reason) => checks.not_run(CUSTOM_CHANNELS_CHECK, reason),
        }
    }

    /// Where people sign in from (`shared-visitor-addresses`, the Node
    /// release's `SharedVisitorAddresses`): a private address several of
    /// them share.
    fn judge_shared_addresses(
        &self,
        checks: &mut Checks,
        shared: Result<Result<Vec<SharedVisitorAddress>, String>, UncheckedReason>,
    ) {
        match shared {
            Ok(Ok(addresses)) => {
                for found in shared_visitor_address_findings(&addresses, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed(SHARED_VISITOR_ADDRESSES_CHECK, err),
            Err(reason) => checks.not_run(SHARED_VISITOR_ADDRESSES_CHECK, reason),
        }
    }

    /// The global probes' copies (`probe-fleet`, the Node release's
    /// `probeFleetFindings`): what each reported in Valkey. Not made where
    /// the server has no Valkey.
    fn judge_probe_fleet(
        &self,
        checks: &mut Checks,
        fleet: Option<Result<Result<Vec<FleetProbe>, String>, UncheckedReason>>,
    ) {
        match fleet {
            Some(Ok(Ok(fleet))) => {
                for found in probe_fleet_findings(&fleet, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(PROBE_FLEET_CHECK, err),
            Some(Err(reason)) => checks.not_run(PROBE_FLEET_CHECK, reason),
            None => checks.not_made(PROBE_FLEET_CHECK, "Valkey is not set up on this server"),
        }
    }

    /// The server's processes (`processes`, the Node release's
    /// `processFindings`): what each process wrote in Valkey, with this
    /// one's own view taken live. Not made where the server has no Valkey,
    /// which each process reports to.
    fn judge_processes(
        &self,
        checks: &mut Checks,
        processes: Option<Result<Result<ProcessFleet, String>, UncheckedReason>>,
    ) {
        match processes {
            Some(Ok(Ok(fleet))) => {
                for found in process_findings(&fleet, self.install_kind) {
                    checks.push(found);
                }
            }
            Some(Ok(Err(err))) => checks.failed(PROCESSES_CHECK, err),
            Some(Err(reason)) => checks.not_run(PROCESSES_CHECK, reason),
            None if self
                .cache
                .as_deref()
                .and_then(|cache| cache.as_valkey())
                .is_some() =>
            {
                checks.not_run(PROCESSES_CHECK, UncheckedReason::DatastoreDown("valkey"));
            }
            None => checks.not_made(PROCESSES_CHECK, "Valkey is not set up on this server"),
        }
    }

    /// The Enterprise license (`enterprise-license`, the Node release's
    /// `enterpriseLicenseFindings`), read within the deadline: nothing to
    /// judge on the Community Edition or OneUptime Cloud.
    async fn check_enterprise_license(&self, checks: &mut Checks) {
        let Some(source) = &self.license else {
            return;
        };
        match within_deadline(source.license()).await {
            Ok(license) => {
                for found in
                    enterprise_license_findings(license.as_ref(), Utc::now(), self.install_kind)
                {
                    checks.push(found);
                }
            }
            Err(reason) => checks.not_run(ENTERPRISE_LICENSE_CHECK, reason),
        }
    }

    /// The latest release the update check saw (`GlobalConfig.latestReleaseVersion`),
    /// when it is newer than this server's (`versionFindings`): said by what
    /// lies in between, as the update check read it ([`UpdateSource`]).
    /// A newer release (`versionFindings`): none while an upgrade to it, or
    /// past it, has not finished - the upgrade's finding says what to do.
    async fn check_version(&self, checks: &mut Checks, upgrade: Option<&Upgrade>) {
        let latest = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "latestReleaseVersion" FROM "GlobalConfig"
               WHERE "deletedAt" IS NULL ORDER BY "createdAt" ASC LIMIT 1"#,
        )
        .fetch_optional(&self.pool)
        .await;
        match latest {
            Ok(latest) => {
                let newer = latest
                    .flatten()
                    .map(|latest| latest.trim().to_string())
                    .filter(|latest| {
                        crate::admin_health::is_update_available(&self.app_version, latest)
                    })
                    .filter(|latest| !upgrade.is_some_and(|upgrade| upgrade.reaches(latest)));
                if let Some(latest) = newer {
                    // What lies in between; a read that fails says so, and
                    // the finding says what is known without it, as Node's.
                    let update = match &self.updates {
                        None => None,
                        Some(updates) => match within_deadline(updates.update()).await {
                            Ok(Ok(update)) => update,
                            Ok(Err(err)) => {
                                checks.failed("version", err);
                                None
                            }
                            Err(reason) => {
                                checks.not_run("version", reason);
                                None
                            }
                        },
                    };
                    checks.push(update_available_finding(
                        &self.app_version,
                        &latest,
                        update.as_ref(),
                        self.install_kind,
                        Utc::now(),
                    ));
                }
            }
            Err(err) => checks.failed("version", err),
        }
    }

    /// The queues: the one furthest behind (`queueFindings`), the queues no
    /// server works and the one with the most scheduled jobs overdue
    /// (`queueWorkerFindings`), and the queue whose jobs keep failing
    /// (`queueJobFailureFindings`).
    async fn check_queues(&self, checks: &mut Checks) -> QueueHealthStatus {
        let mut status = QueueHealthStatus {
            table_present: true,
            ..QueueHealthStatus::default()
        };

        match sqlx::query(
            r#"
            SELECT "queue",
                   COUNT(*) FILTER (WHERE "status" = 'queued') AS queued_cnt,
                   COUNT(*) FILTER (WHERE "status" = 'running') AS running_cnt
            FROM "ou_jobs"
            GROUP BY "queue"
            "#,
        )
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => {
                for row in rows {
                    let queue: String = row.try_get("queue").unwrap_or_default();
                    let queued =
                        u64::try_from(row.try_get::<i64, _>("queued_cnt").unwrap_or(0).max(0))
                            .unwrap_or(0);
                    let running =
                        u64::try_from(row.try_get::<i64, _>("running_cnt").unwrap_or(0).max(0))
                            .unwrap_or(0);
                    status.queued = status.queued.saturating_add(queued);
                    status.running = status.running.saturating_add(running);
                    status.by_queue.insert(
                        queue,
                        QueueBacklogEntry {
                            queued,
                            running,
                            ..QueueBacklogEntry::default()
                        },
                    );
                }
            }
            Err(err) => {
                status.table_present = false;
                for check in ["queues", "queue-workers", "queue-job-failures"] {
                    checks.failed(check, &err);
                }
                return status;
            }
        }

        let failing = self.read_job_failures(&mut status, checks).await;
        let without_workers = self.read_queue_liveness(&mut status, checks).await;

        // The queue furthest behind, of those a server works.
        let behind = status
            .by_queue
            .iter()
            .filter(|(queue, entry)| {
                entry.queued > self.thresholds.queue_backlog && !without_workers.contains(*queue)
            })
            .max_by_key(|(_, entry)| entry.queued);
        if let Some((queue, entry)) = behind {
            let catalogue = catalogue();
            checks.push(
                finding(
                    "queue-backlog",
                    InstallationHealthLevel::Warn,
                    self.install_kind,
                )
                .value("count", entry.queued.to_string())
                .value("queue", queue.clone())
                .admin_path(self.queues_admin_path(catalogue.admin_path("capacity")))
                .guide_path(catalogue.guide("queueWorkers"))
                .build(),
            );
        }

        if let Some(found) = failing {
            checks.push(found);
        }
        if let Some(found) = self.audit_log_entries_finding().await {
            checks.push(found);
        }

        status
    }

    /// Audit log entries ClickHouse did not store (#12933,
    /// `auditLogEntryFindings`): while the audit log's queue keeps failed
    /// jobs, each holding one entry or more that is stored nowhere else.
    /// Worth a look: OneUptime works, but the audit log misses them until a
    /// master admin retries them. Nothing is said where the count was not
    /// read.
    async fn audit_log_entries_finding(&self) -> Option<HealthFinding> {
        let kept: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_job_dead_letters" WHERE "queue" = $1"#)
                .bind(AUDIT_LOG_WRITE_QUEUE)
                .fetch_one(&self.pool)
                .await
                .ok()?;
        let kept = u64::try_from(kept).ok().filter(|kept| *kept > 0)?;
        let catalogue = catalogue();
        Some(
            finding(
                AUDIT_LOG_ENTRIES_NOT_STORED,
                InstallationHealthLevel::Warn,
                self.install_kind,
            )
            .plural("entries", catalogue.plural("auditLogEntries", kept))
            .admin_path(self.queues_admin_path(catalogue.admin_path("overview")))
            .guide_path(catalogue.guide("auditLogEntriesNotStored"))
            .build(),
        )
    }

    /// Background Queues, on the Enterprise Edition; the page of every
    /// edition `community` names elsewhere (`getQueuesAdminPath`).
    fn queues_admin_path<'a>(&self, community: &'a str) -> &'a str {
        if self.is_enterprise_edition == Some(false) {
            community
        } else {
            catalogue().admin_path("queues")
        }
    }

    /// The jobs that failed for good in each queue, and the finding of the
    /// queue whose jobs keep failing now: as many failed in the last 15
    /// minutes as OneUptime Health's limit, or more. A job that fails is
    /// tried again here before it fails for good, so only those count.
    async fn read_job_failures(
        &self,
        status: &mut QueueHealthStatus,
        checks: &mut Checks,
    ) -> Option<HealthFinding> {
        let recent_ms = i64::try_from(catalogue().limits.queue_job_failures_recent_ms)
            .unwrap_or(15 * 60 * 1000);
        let rows = match sqlx::query(
            r#"
            SELECT "queue",
                   COUNT(*) FILTER (WHERE "failed_at" >= NOW() - INTERVAL '1 hour') AS last_hour,
                   COUNT(*) FILTER (WHERE "failed_at" >= NOW() - ($1::bigint * INTERVAL '1 millisecond')) AS recent,
                   (ARRAY_AGG(COALESCE("payload"->>'jobName', "payload"->>'type') ORDER BY "failed_at" DESC))[1] AS job,
                   (ARRAY_AGG("last_error" ORDER BY "failed_at" DESC))[1] AS reason
            FROM "ou_job_dead_letters"
            WHERE "failed_at" >= NOW() - INTERVAL '1 hour'
            GROUP BY "queue"
            "#,
        )
        .bind(recent_ms)
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                checks.failed("queue-job-failures", err);
                return None;
            }
        };

        let mut failing: Vec<(String, u64, String, String)> = Vec::new();
        for row in rows {
            let queue: String = row.try_get("queue").unwrap_or_default();
            let last_hour =
                u64::try_from(row.try_get::<i64, _>("last_hour").unwrap_or(0).max(0)).unwrap_or(0);
            let recent =
                u64::try_from(row.try_get::<i64, _>("recent").unwrap_or(0).max(0)).unwrap_or(0);
            status.dead_lettered_last_hour =
                status.dead_lettered_last_hour.saturating_add(last_hour);
            status
                .by_queue
                .entry(queue.clone())
                .or_default()
                .dead_lettered_last_hour = last_hour;
            if recent >= self.thresholds.queue_job_failures.max(1) {
                let job: Option<String> = row.try_get("job").ok().flatten();
                let reason: Option<String> = row.try_get("reason").ok().flatten();
                failing.push((
                    queue,
                    recent,
                    job.filter(|job| !job.trim().is_empty())
                        .unwrap_or_else(|| "unknown".to_string()),
                    reason
                        .map(|reason| first_line(&reason))
                        .filter(|reason| !reason.is_empty())
                        .unwrap_or_else(|| "-".to_string()),
                ));
            }
        }
        failing.sort_by_key(|f| std::cmp::Reverse(f.1));
        let (queue, count, job, reason) = failing.first()?.clone();
        let catalogue = catalogue();
        let others: Vec<&str> = failing.iter().skip(1).map(|f| f.0.as_str()).collect();
        let mut built = finding(
            "background-jobs-failing",
            InstallationHealthLevel::Warn,
            self.install_kind,
        )
        .words(catalogue.word(if others.is_empty() {
            "backgroundJobsFailing.one"
        } else {
            "backgroundJobsFailing.several"
        }))
        .value("queue", queue.clone())
        .value("job", job)
        .value("reason", reason)
        .plural("failures", catalogue.plural("queueJobFailures", count))
        .admin_path(catalogue.admin_path("queues"))
        .guide_path(catalogue.guide("backgroundJobsFailing"))
        // The jobs that failed for good are kept: retrying them runs them again.
        .action(HealthAction::new(
            "retry-failed-jobs",
            BTreeMap::from([("queue".to_string(), queue)]),
        ));
        if !others.is_empty() {
            built = built.value("queues", others.join(", "));
        }
        Some(built.build())
    }

    /// Who works each queue, and the scheduled jobs overdue: the
    /// `no-queue-workers` and `scheduled-jobs-overdue` findings. Answers the
    /// monitored queues no server works.
    async fn read_queue_liveness(
        &self,
        status: &mut QueueHealthStatus,
        checks: &mut Checks,
    ) -> BTreeSet<String> {
        let mut without_workers: Vec<String> = Vec::new();
        let mut liveness_queues: BTreeSet<String> = self.monitored_queues.iter().cloned().collect();
        liveness_queues.extend(status.by_queue.keys().cloned());
        if liveness_queues.is_empty() {
            return BTreeSet::new();
        }
        let ordered: Vec<String> = liveness_queues.into_iter().collect();
        let refs: Vec<&str> = ordered.iter().map(String::as_str).collect();
        let snapshots = match PgJobQueue::new(self.pool.clone())
            .queue_liveness(&refs, Utc::now(), OVERDUE_SCHEDULED_JOB_AFTER)
            .await
        {
            Ok(snapshots) => snapshots,
            Err(err) => {
                checks.failed("queue-workers", err);
                return BTreeSet::new();
            }
        };

        let mut worst_overdue: Option<(String, u64)> = None;
        for snap in snapshots {
            let entry = status.by_queue.entry(snap.queue.clone()).or_default();
            entry.workers = snap.workers;
            entry.worker_releases = snap.releases;
            entry.overdue = snap.overdue;

            let is_monitored = self.monitored_queues.contains(&snap.queue);
            if is_monitored && snap.workers == Some(0) {
                without_workers.push(snap.queue);
            } else if snap.workers != Some(0) {
                let overdue = snap.overdue.unwrap_or(0);
                if overdue > 0
                    && worst_overdue
                        .as_ref()
                        .is_none_or(|(_, best)| overdue > *best)
                {
                    worst_overdue = Some((snap.queue, overdue));
                }
            }
        }

        let catalogue = catalogue();
        if !without_workers.is_empty() {
            without_workers.sort_by_key(|name| {
                QUEUE_PRIORITY_ORDER
                    .iter()
                    .position(|p| p == name)
                    .unwrap_or(QUEUE_PRIORITY_ORDER.len())
            });
            let (words, level) = if without_workers.iter().any(|q| q == PAGING_QUEUE) {
                ("noQueueWorkers.paging", InstallationHealthLevel::Fix)
            } else if without_workers.iter().any(|q| q == NOTIFICATIONS_QUEUE) {
                ("noQueueWorkers.notifications", InstallationHealthLevel::Fix)
            } else {
                ("noQueueWorkers.other", InstallationHealthLevel::Warn)
            };
            checks.push(
                finding("no-queue-workers", level, self.install_kind)
                    .words(catalogue.word(words))
                    .value("queues", without_workers.join(", "))
                    .admin_path(catalogue.admin_path("queues"))
                    .guide_path(catalogue.guide("queueWorkers"))
                    .build(),
            );
        }

        if let Some((queue, count)) = worst_overdue {
            checks.push(
                finding(
                    "scheduled-jobs-overdue",
                    InstallationHealthLevel::Warn,
                    self.install_kind,
                )
                .value("queue", queue)
                .plural("jobs", catalogue.plural("scheduledJobs", count))
                .admin_path(catalogue.admin_path("queues"))
                .guide_path(catalogue.guide("queueWorkers"))
                .build(),
            );
        }

        without_workers.into_iter().collect()
    }

    async fn check_workers(&self) -> WorkerHealthStatus {
        let active_cron_leases = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "ou_cron_leases"
               WHERE "lease_expires_at" > NOW()
                 AND NOT starts_with("job_name", $1)"#,
        )
        .bind(QUEUE_WORKER_HEARTBEAT_PREFIX)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);
        let active_workers = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(DISTINCT CASE
                   WHEN starts_with("job_name", $1) THEN split_part("job_name", ':', 3)
                   ELSE "owner_id"
               END)
               FROM "ou_cron_leases"
               WHERE "lease_expires_at" > NOW()"#,
        )
        .bind(QUEUE_WORKER_HEARTBEAT_PREFIX)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);

        WorkerHealthStatus {
            active_cron_leases: u64::try_from(active_cron_leases.max(0)).unwrap_or(0),
            active_workers: u64::try_from(active_workers.max(0)).unwrap_or(0),
        }
    }

    /// The global probes, and each that stopped reporting while another
    /// still reports, the one stopped longest first, with what it leaves of
    /// its monitors (`globalProbeDisconnectedFindings`). While none reports,
    /// the server setup checklist says so, as it always did.
    /// The connected global probes on another release than the server's, or
    /// whose replicas run different ones (`globalProbeReleaseFindings`),
    /// read within the deadline under the `global-probes` check.
    async fn check_probe_releases(
        &self,
        checks: &mut Checks,
        replicas: &BTreeMap<String, Vec<ReplicaDiagnostics>>,
        since: Option<DateTime<Utc>>,
    ) {
        match within_deadline(read_global_probe_releases(&self.pool)).await {
            Ok(Ok(probes)) => {
                let found = global_probe_release_findings(
                    &self.app_version,
                    since,
                    Utc::now(),
                    &probes,
                    |probe_id| {
                        replicas
                            .get(probe_id)
                            .map(|replicas| replicas.iter().map(ReplicaRelease::of).collect())
                            .unwrap_or_default()
                    },
                    self.install_kind,
                );
                for found in found {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed("global-probes", err),
            Err(reason) => checks.not_run("global-probes", reason),
        }
    }

    async fn check_probes(
        &self,
        checks: &mut Checks,
        fleet_replicas: &BTreeMap<String, Vec<ReplicaDiagnostics>>,
    ) -> ProbeFleetHealthStatus {
        // The App replicas that still answer most probe requests for work
        // busy, from the views they write to Valkey (`probeWorkFindings`).
        // Views that cannot be read say nothing, as in Node.
        let mut is_work_refused = false;
        if let Some(cache) = self.cache.as_deref() {
            let read = tokio::time::timeout(
                READ_DEADLINE,
                read_work_refusals(cache, &self.probe_scheduling_key, Utc::now()),
            )
            .await
            .ok()
            .flatten();
            is_work_refused = read
                .as_ref()
                .is_some_and(|refusals| refusals.is_refusing_now());
            for found in probe_work_findings(read.as_ref(), self.install_kind) {
                checks.push(found);
            }
        }
        // The connected global probes that are behind (#9488, #9499), each
        // with whose settings it is set by and how it runs, as its copies say.
        match within_deadline(read_global_probes_behind(&self.pool)).await {
            Ok(Ok(behind)) => {
                let now = Utc::now();
                let mut probes: Vec<BehindProbe> = Vec::with_capacity(behind.len());
                for behind in behind {
                    let replicas = fleet_replicas
                        .get(&behind.id.to_string())
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    let (config_env_prefix, run_by) = run_by(replicas, now);
                    // What one behind on its devices needs to keep up, when
                    // that can be told (`withDevicePollCapacity`); global
                    // probes are few, so each is read in turn.
                    let capacity = match &self.device_poll_capacity {
                        Some(source) if behind.work == BEHIND_ON_DEVICE_POLLS => {
                            within_deadline(source.capacity(behind.id))
                                .await
                                .ok()
                                .flatten()
                        }
                        _ => None,
                    };
                    probes.push(BehindProbe {
                        behind,
                        config_env_prefix,
                        run_by,
                        capacity,
                    });
                }
                for found in probe_behind_findings(&probes, is_work_refused, self.install_kind) {
                    checks.push(found);
                }
            }
            Ok(Err(err)) => checks.failed("global-probes", err),
            Err(reason) => checks.not_run("global-probes", reason),
        }
        let cutoff = Utc::now() - ChronoDuration::seconds(GLOBAL_PROBE_ALIVE_WINDOW_SECS);
        let rows = match sqlx::query(
            r#"
            SELECT "_id", COALESCE("name", '') AS "name", "isGlobalProbe",
                   LOWER(COALESCE("connectionStatus", '')) AS "connectionStatus", "lastAlive"
            FROM "Probe"
            WHERE "deletedAt" IS NULL
            "#,
        )
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                checks.failed("global-probes", err);
                return ProbeFleetHealthStatus::default();
            }
        };

        let mut fleet = ProbeFleetHealthStatus::default();
        let mut reporting = 0_u64;
        let mut stopped: Vec<(Uuid, String, DateTime<Utc>)> = Vec::new();
        for row in rows {
            let id: Option<Uuid> = row.try_get("_id").ok();
            let name: String = row.try_get("name").unwrap_or_default();
            let is_global: bool = row.try_get("isGlobalProbe").unwrap_or(false);
            let connection: String = row.try_get("connectionStatus").unwrap_or_default();
            let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
            if !is_global {
                fleet.project_total += 1;
                if connection == "connected" {
                    fleet.project_connected += 1;
                }
                continue;
            }
            fleet.global_total += 1;
            if connection == "connected" {
                reporting += 1;
                if last_alive.is_none_or(|at| at >= cutoff) {
                    fleet.global_connected += 1;
                }
            } else if connection == "disconnected" {
                if let (Some(id), Some(at)) = (id, last_alive) {
                    stopped.push((id, name, at));
                }
            }
        }

        if reporting == 0 || stopped.is_empty() {
            return fleet;
        }

        let ids: Vec<Uuid> = stopped.iter().map(|(id, _, _)| *id).collect();
        let counts = match monitors_of_probes(&self.pool, &ids).await {
            Ok(counts) => counts,
            Err(err) => {
                checks.failed("global-probes", err);
                return fleet;
            }
        };
        let now = Utc::now();
        stopped.sort_by_key(|(_, _, at)| *at);
        let catalogue = catalogue();
        for (id, name, last_alive) in stopped {
            let (monitors, unchecked_count) = counts.get(&id).copied().unwrap_or((0, 0));
            let unchecked_count = unchecked_count.min(monitors);
            if is_left_behind(monitors, last_alive, now) {
                continue;
            }
            let fewer = monitors.saturating_sub(unchecked_count);
            let words = match (unchecked_count > 0, fewer > 0) {
                (true, true) => None,
                (true, false) => Some("globalProbeDisconnected.unchecked"),
                (false, true) => Some("globalProbeDisconnected.fewer"),
                (false, false) => Some("globalProbeDisconnected.unused"),
            };
            let level = if unchecked_count > 0 {
                InstallationHealthLevel::Fix
            } else {
                InstallationHealthLevel::Warn
            };
            let probe_name = if name.trim().is_empty() {
                id.to_string()
            } else {
                name.trim().to_string()
            };
            let mut built = finding(
                &format!("global-probe-disconnected-{id}"),
                level,
                self.install_kind,
            )
            .value("probe", probe_name)
            .time("time", last_alive)
            .admin_path(catalogue.admin_path("globalProbes"));
            if let Some(words) = words {
                built = built.words(catalogue.word(words));
            }
            if unchecked_count == 0 && fewer == 0 {
                built = built.fix(catalogue.sentence("unusedGlobalProbeFix"));
            }
            if unchecked_count > 0 {
                built = built.plural(
                    "unchecked",
                    catalogue.plural("monitorsCheckedByNoOtherProbe", unchecked_count),
                );
            }
            if fewer > 0 {
                built = built.plural(
                    "fewer",
                    catalogue.plural("monitorsCheckedFromFewerProbes", fewer),
                );
            }
            checks.push(built.build());
        }

        fleet
    }
}

/// A migration's timestamp: its row's, else the digits that end its name
/// (`timestampOf`).
pub(crate) fn migration_timestamp(name: &str, row_timestamp: Option<i64>) -> Option<i64> {
    if let Some(timestamp) = row_timestamp.filter(|t| *t > 0) {
        return Some(timestamp);
    }
    let digits: String = name
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    (digits.len() >= 10)
        .then(|| digits.parse::<i64>().ok())
        .flatten()
        .filter(|t| *t > 0)
}

/// The newest of `names` by the digits that end each
/// (`newestSchemaMigrationTimestamp`); `None` when none ends with a time.
pub(crate) fn newest_migration_timestamp<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> Option<i64> {
    names
        .into_iter()
        .filter_map(|name| migration_timestamp(name, None))
        .max()
}

/// The schema migrations `applied` (name, row timestamp) that a newer
/// release applied: unknown to this release, and later than the newest it
/// knows; oldest first (`readSchemaMigrationsAhead`). None when this
/// release's names carry no time.
pub(crate) fn schema_migrations_ahead(
    known: &BTreeSet<String>,
    applied: &[(String, Option<i64>)],
) -> Vec<String> {
    let Some(newest) = newest_migration_timestamp(known.iter().map(String::as_str)) else {
        return Vec::new();
    };
    let mut ahead: Vec<(i64, &str)> = applied
        .iter()
        .filter(|(name, _)| !name.is_empty() && !known.contains(name.as_str()))
        .filter_map(|(name, timestamp)| {
            migration_timestamp(name, *timestamp)
                .filter(|t| *t > newest)
                .map(|t| (t, name.as_str()))
        })
        .collect();
    // A stable sort, as the Node release's: equal times keep the rows' order.
    ahead.sort_by_key(|(timestamp, _)| *timestamp);
    ahead
        .into_iter()
        .map(|(_, name)| name.to_string())
        .collect()
}

/// A version a `MigratedBy` record can name: known, and on one line
/// (`isRecordedVersion`, and the record's `(.+)$`, which no line ends).
fn is_recorded_version(version: &str) -> bool {
    let trimmed = ou_config::js::trim(version);
    !trimmed.is_empty()
        && !trimmed.eq_ignore_ascii_case("unknown")
        && !version.contains(['\r', '\n', '\u{2028}', '\u{2029}'])
}

/// The newest release ahead of this one that recorded migrating this
/// database, and when it first did (`readMigratedByAhead`): of the executed
/// `DataMigrations` records `MigratedBy:<its newest schema migration>:<version>`
/// whose migration is later than `newest_known`, the latest; the first of
/// those written at one millisecond.
pub(crate) fn migrated_by_ahead<'a>(
    rows: impl IntoIterator<Item = (&'a str, Option<DateTime<Utc>>)>,
    newest_known: i64,
) -> Option<(String, DateTime<Utc>)> {
    let mut latest: Option<(String, DateTime<Utc>)> = None;
    for (name, executed_at) in rows {
        let Some((timestamp, version)) = name
            .strip_prefix("MigratedBy:")
            .and_then(|rest| rest.split_once(':'))
        else {
            continue;
        };
        let is_timestamp = timestamp.len() >= 10 && timestamp.bytes().all(|b| b.is_ascii_digit());
        let Some(at) =
            executed_at.and_then(|at| DateTime::from_timestamp_millis(at.timestamp_millis()))
        else {
            continue;
        };
        if !is_timestamp
            || version.is_empty()
            || !is_recorded_version(version)
            || !timestamp.parse::<i64>().is_ok_and(|t| t > newest_known)
        {
            continue;
        }
        if latest.as_ref().is_none_or(|(_, latest_at)| at > *latest_at) {
            latest = Some((ou_config::js::trim(version).to_string(), at));
        }
    }
    latest
}

/// The install whose steps a migration finding's fix names, and the values
/// it fills them with (`MigrationFixOn`): this install's, unless it runs on
/// Kubernetes with no migrate Job it can name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationFixOn {
    /// The install kind whose fix to name, or this server's when `None`.
    pub install_kind: Option<InstallKind>,
    /// `release`, `namespace` and `chartVersion` on Kubernetes.
    pub values: Vec<(String, String)>,
}

/// The chart's migrate Job, when the app does not run the migrations at boot
/// (`getMigrateJob`): its Helm release and namespace, when they read as
/// Kubernetes names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrateJob {
    /// `HELM_RELEASE_NAME`.
    pub release: Option<String>,
    /// `POD_NAMESPACE`.
    pub namespace: Option<String>,
}

impl MigrateJob {
    /// The migrate Job `RUN_DATABASE_MIGRATIONS_ON_BOOT=false` says runs the
    /// migrations, as `env` names it; `None` when the app runs them.
    pub fn from_env(env: &ou_config::EnvSource) -> Option<Self> {
        if env.get("RUN_DATABASE_MIGRATIONS_ON_BOOT") != Some("false") {
            return None;
        }
        Some(Self {
            release: kubernetes_name(env.get("HELM_RELEASE_NAME")),
            namespace: kubernetes_name(env.get("POD_NAMESPACE")),
        })
    }
}

/// A Kubernetes object name, or nothing (`readKubernetesName`).
pub(crate) fn kubernetes_name(value: Option<&str>) -> Option<String> {
    let name = value.unwrap_or_default().trim();
    let bytes = name.as_bytes();
    let is_edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let is_name = !bytes.is_empty()
        && bytes.len() <= 253
        && bytes.first().copied().is_some_and(is_edge)
        && bytes.last().copied().is_some_and(is_edge)
        && bytes.iter().all(|&b| is_edge(b) || b == b'-' || b == b'.');
    is_name.then(|| name.to_string())
}

/// Whose fix a migration finding names (`getMigrationFixOn`).
pub fn migration_fix_on(
    install_kind: InstallKind,
    migrate_job: Option<&MigrateJob>,
    version: &str,
) -> MigrationFixOn {
    if install_kind != InstallKind::Kubernetes {
        return MigrationFixOn {
            install_kind: Some(install_kind),
            values: Vec::new(),
        };
    }
    let Some(job) = migrate_job else {
        return MigrationFixOn {
            install_kind: Some(InstallKind::Unknown),
            values: Vec::new(),
        };
    };
    let or = |value: Option<&String>, unknown: &str| {
        value.map_or_else(|| unknown.to_string(), Clone::clone)
    };
    MigrationFixOn {
        install_kind: Some(InstallKind::Kubernetes),
        values: vec![
            ("release".to_string(), or(job.release.as_ref(), "<release>")),
            (
                "namespace".to_string(),
                or(job.namespace.as_ref(), "<namespace>"),
            ),
            (
                "chartVersion".to_string(),
                if version.is_empty() {
                    "<chart version>".to_string()
                } else {
                    version.to_string()
                },
            ),
        ],
    }
}

/// The TypeORM migrations this release's baseline holds: what a database
/// this release migrated has applied (`ou_db_pg::Baseline`).
fn baseline_migrations() -> Option<Arc<ShippedMigrations>> {
    static KNOWN: OnceLock<Option<Arc<ShippedMigrations>>> = OnceLock::new();
    KNOWN
        .get_or_init(|| match crate::migration_status::read_shipped_migrations() {
            Ok((schema, data)) => Some(Arc::new(ShippedMigrations { schema, data })),
            Err(err) => {
                tracing::error!(error = %err, "The migrations this release holds could not be read: OneUptime Health says its migrations check did not run.");
                None
            }
        })
        .clone()
}

/// The migrations a release ships: its schema migrations, by their time, and
/// its data migrations, in the order they run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShippedMigrations {
    /// The schema migrations (`SchemaMigrationList.getNames`).
    pub schema: Vec<String>,
    /// The data migrations, in the order they run.
    pub data: Vec<String>,
}

/// What a time no one recorded reads as (`formatTime(null)`).
const UNKNOWN_DATE: &str = "an unknown date";

/// The latest failed attempt of a migration that is still pending
/// (`getPendingMigrationFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMigrationFailure {
    /// The migration.
    pub name: String,
    /// Its error, or that none was recorded.
    pub reason: String,
    /// When it was tried, when that is known.
    pub at: Option<DateTime<Utc>>,
}

/// Schema migrations a newer release applied (`MigrationsAhead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationsAhead {
    /// How many this release does not know.
    pub count: u64,
    /// The newer release that recorded migrating the database, and when.
    pub migrated_by: Option<(String, DateTime<Utc>)>,
}

/// What OneUptime Health reads of the Migrations page's answer
/// (`getInstallationHealthFacts`' migrations, and the startup migrations
/// that failed).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationFacts {
    /// The schema and data migrations the database has not applied, of the
    /// runners PostgreSQL answered for.
    pub pending: u64,
    /// The latest failure of a pending migration: the schema migrations'
    /// first, then the data migrations'.
    pub failure: Option<PendingMigrationFailure>,
    /// The latest startup migration that failed and has not run since.
    pub startup_failure: Option<PendingMigrationFailure>,
    /// Schema migrations a newer release applied, when there are some.
    pub ahead: Option<MigrationsAhead>,
    /// An upgrade to a newer release that has not finished.
    pub upgrade: Option<Upgrade>,
    /// What the latest ClickHouse schema sync found, with the data
    /// migrations left that may change it.
    pub clickhouse_schema: Option<ClickhouseSchema>,
    /// The runners whose status could not be read, and why.
    pub unread: Vec<String>,
}

impl MigrationFacts {
    /// The facts of `answer`, as `GET /api/admin/health/migrations` answers it.
    pub fn read(answer: &serde_json::Value) -> Self {
        let postgres = answer.get("postgres");
        let data = answer.get("dataMigrations");
        let mut unread = Vec::new();
        for (status, runner) in [(postgres, "schema migrations"), (data, "data migrations")] {
            if let Some(error) = status
                .and_then(|status| status.get("error"))
                .and_then(serde_json::Value::as_str)
            {
                unread.push(format!("{error} ({runner})"));
            }
        }
        let ahead = postgres
            .filter(|status| is_connected(status))
            .and_then(|status| status.get("migrationsAhead"))
            .and_then(serde_json::Value::as_array)
            .map(|names| u64::try_from(names.len()).unwrap_or(0))
            .filter(|count| *count > 0)
            .map(|count| MigrationsAhead {
                count,
                migrated_by: data.and_then(|status| status.get("migratedBy")).and_then(
                    |recorded| {
                        let version = recorded.get("version")?.as_str()?;
                        let at = recorded.get("at")?.as_str()?;
                        let at = DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&Utc);
                        is_recorded_version(version)
                            .then(|| (ou_config::js::trim(version).to_string(), at))
                    },
                ),
            });
        let startup_failure = answer
            .get("startupMigrations")
            .and_then(|startup| startup.get("recentFailures"))
            .and_then(serde_json::Value::as_array)
            .and_then(|failures| {
                failures.iter().find_map(|row| {
                    let name = row.get("migrationName")?.as_str()?.trim();
                    (!name.is_empty()).then(|| failure_of(row, name))
                })
            });
        Self {
            pending: pending_of(postgres) + pending_of(data),
            failure: pending_failure_of(postgres).or_else(|| pending_failure_of(data)),
            startup_failure,
            ahead,
            upgrade: answer.get("upgrade").and_then(Upgrade::read),
            clickhouse_schema: answer
                .get("clickhouseSchema")
                .and_then(|sync| ClickhouseSchema::read(sync, pending_of(data))),
            unread,
        }
    }
}

/// Whether a runner's status was read from PostgreSQL.
fn is_connected(status: &serde_json::Value) -> bool {
    status.get("connected").and_then(serde_json::Value::as_bool) == Some(true)
}

/// The pending migrations of a runner PostgreSQL answered for (`pendingOf`).
fn pending_of(status: Option<&serde_json::Value>) -> u64 {
    status
        .filter(|status| is_connected(status))
        .and_then(|status| status.get("totalPending"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

/// The latest failed attempt of one of the runner's pending migrations
/// (`getPendingMigrationFailure`).
fn pending_failure_of(status: Option<&serde_json::Value>) -> Option<PendingMigrationFailure> {
    let status = status?;
    let pending: BTreeSet<&str> = status
        .get("pendingMigrations")
        .and_then(serde_json::Value::as_array)
        .map(|names| names.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    status
        .get("recentFailures")
        .and_then(serde_json::Value::as_array)?
        .iter()
        .find_map(|row| {
            let name = row.get("migrationName")?.as_str()?;
            (!name.is_empty() && pending.contains(name)).then(|| failure_of(row, name))
        })
}

/// A failed attempt of `name`, as a finding names it: its error, or that none
/// was recorded, and when it was tried.
fn failure_of(row: &serde_json::Value, name: &str) -> PendingMigrationFailure {
    let reason = row
        .get("errorMessage")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .unwrap_or(crate::migration_status::UPGRADE_NO_ERROR_RECORDED);
    PendingMigrationFailure {
        name: name.to_string(),
        reason: reason.to_string(),
        at: row
            .get("attemptedAt")
            .and_then(serde_json::Value::as_str)
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc)),
    }
}

#[async_trait]
impl InstallationHealthFindings for PgInstallationHealthFindings {
    async fn findings(&self) -> Result<Vec<InstallationHealthFinding>, String> {
        let report = self.evaluate_detailed().await;
        Ok(report.to_status_findings())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::EnvSource;

    #[test]
    fn the_migration_facts_are_read_as_node_reads_them() -> Result<(), chrono::ParseError> {
        let answer = serde_json::json!({
            "postgres": {
                "connected": true,
                "totalPending": 1,
                "pendingMigrations": ["Schema1700000000000"],
                "migrationsAhead": ["Newer9999999999990"],
                "recentFailures": [
                    { "migrationName": "AppliedLongAgo", "errorMessage": "old" },
                    { "migrationName": "Schema1700000000000", "errorMessage": "  ", "attemptedAt": "2026-12-01T10:00:00.000Z" },
                ],
            },
            "dataMigrations": {
                "connected": true,
                "totalPending": 2,
                "pendingMigrations": ["DataOne", "DataTwo"],
                "recentFailures": [{ "migrationName": "DataTwo", "errorMessage": "boom" }],
                "migratedBy": { "version": "19.0.0", "at": "2026-12-01T09:00:00.000Z" },
            },
            "startupMigrations": {
                "recentFailures": [
                    { "migrationName": " ", "errorMessage": "nameless" },
                    { "migrationName": "ApplyKey", "errorMessage": "refused" },
                ],
            },
        });
        let facts = MigrationFacts::read(&answer);
        assert_eq!(facts.pending, 3);
        // The schema migrations' failure first; one whose migration is
        // applied is no failure of a pending one.
        assert_eq!(
            facts.failure,
            Some(PendingMigrationFailure {
                name: "Schema1700000000000".to_string(),
                reason: "no error was recorded".to_string(),
                at: Some(DateTime::parse_from_rfc3339("2026-12-01T10:00:00Z")?.with_timezone(&Utc)),
            })
        );
        assert_eq!(
            facts
                .startup_failure
                .map(|failure| (failure.name, failure.reason, failure.at)),
            Some(("ApplyKey".to_string(), "refused".to_string(), None))
        );
        assert_eq!(
            facts.ahead,
            Some(MigrationsAhead {
                count: 1,
                migrated_by: Some((
                    "19.0.0".to_string(),
                    DateTime::parse_from_rfc3339("2026-12-01T09:00:00Z")?.with_timezone(&Utc)
                )),
            })
        );
        assert!(facts.unread.is_empty());

        // A runner PostgreSQL did not answer for counts nothing, and says why.
        let unread = MigrationFacts::read(&serde_json::json!({
            "postgres": { "connected": false, "totalPending": 4, "error": "relation \"migrations\" does not exist" },
            "dataMigrations": { "connected": true, "totalPending": 0, "pendingMigrations": [] },
        }));
        assert_eq!(unread.pending, 0);
        assert_eq!(unread.failure, None);
        assert_eq!(unread.ahead, None);
        assert_eq!(
            unread.unread,
            vec!["relation \"migrations\" does not exist (schema migrations)".to_string()]
        );
        // The data migrations' failure when no schema migration failed.
        let data_failed = MigrationFacts::read(&serde_json::json!({
            "postgres": { "connected": true, "totalPending": 0, "pendingMigrations": [] },
            "dataMigrations": answer["dataMigrations"].clone(),
        }));
        assert_eq!(
            data_failed
                .failure
                .map(|failure| (failure.name, failure.reason)),
            Some(("DataTwo".to_string(), "boom".to_string()))
        );
        Ok(())
    }

    #[test]
    fn each_kind_this_release_finds_is_found_by_a_check_it_makes() {
        let catalogue = catalogue();
        let of_check = |kinds: &'static [&'static str], check: &'static str| {
            kinds.iter().map(move |kind| (*kind, check))
        };
        let kinds = CHECK_OF_FINDING
            .iter()
            .copied()
            .chain(of_check(&VALKEY_HEALTH_FINDINGS, VALKEY_HEALTH_CHECK))
            .chain(of_check(&POSTGRES_HEALTH_FINDINGS, POSTGRES_HEALTH_CHECK))
            .chain(of_check(
                &CLICKHOUSE_HEALTH_FINDINGS,
                CLICKHOUSE_HEALTH_CHECK,
            ))
            .chain(of_check(&RECEIVING_FINDINGS, RECEIVING_CHECK))
            .chain(of_check(&SCHEDULED_JOBS_FINDINGS, SCHEDULED_JOBS_CHECK))
            .chain(of_check(&PROBE_FLEET_FINDINGS, PROBE_FLEET_CHECK));
        for (kind, check) in kinds {
            assert!(
                catalogue.findings.contains_key(kind),
                "{kind} is a finding of OneUptime Health"
            );
            assert!(
                CHECKS_MADE.contains(&check),
                "{check} is made by this release"
            );
            assert_eq!(check_of_finding(kind), Some(check));
        }
        assert_eq!(
            check_of_finding("clickhouse-inserts-refused"),
            Some(CLICKHOUSE_HEALTH_CHECK)
        );
        assert_eq!(
            check_of_finding("retention-not-applied"),
            Some(CLICKHOUSE_HEALTH_CHECK)
        );
        assert_eq!(check_of_finding("update-available"), Some("version"));
    }

    #[test]
    fn the_monitored_queues_are_pagings_notifications_and_the_rest() {
        assert_eq!(
            MONITORED_QUEUES,
            ["WorkerCritical", "WorkerNotifications", "Worker"]
        );
    }

    #[test]
    fn a_migration_is_dated_by_its_row_else_by_the_digits_its_name_ends_with() {
        assert_eq!(
            migration_timestamp("AddThing1717171717171", None),
            Some(1_717_171_717_171)
        );
        assert_eq!(
            migration_timestamp("AddThing1717171717171", Some(1_800_000_000_000)),
            Some(1_800_000_000_000)
        );
        assert_eq!(
            migration_timestamp("AddThing1717171717171", Some(0)),
            Some(1_717_171_717_171)
        );
        assert_eq!(migration_timestamp("AddThing123", None), None);
        assert_eq!(migration_timestamp("NoDigits", None), None);
    }

    #[test]
    fn migrations_ahead_are_those_a_newer_release_applied_oldest_first() {
        let known: BTreeSet<String> = ["Old1700000000000", "Newest1800000000000"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        let applied = vec![
            ("Old1700000000000".to_string(), Some(1_700_000_000_000)),
            ("Newest1800000000000".to_string(), Some(1_800_000_000_000)),
            // Dropped by a later release: older than this one's newest.
            ("Dropped1750000000000".to_string(), Some(1_750_000_000_000)),
            ("Later1900000000002".to_string(), Some(1_900_000_000_002)),
            ("Later1900000000001".to_string(), None),
            // Dated by its row, whatever its name says.
            ("Renamed".to_string(), Some(1_900_000_000_000)),
        ];
        assert_eq!(
            schema_migrations_ahead(&known, &applied),
            vec!["Renamed", "Later1900000000001", "Later1900000000002"]
        );
        let undated: BTreeSet<String> = ["NoTime".to_string()].into_iter().collect();
        assert!(schema_migrations_ahead(&undated, &applied).is_empty());
        assert_eq!(
            newest_migration_timestamp(["A1700000000000", "B123", "C1800000000000"]),
            Some(1_800_000_000_000)
        );
    }

    #[test]
    fn the_newest_release_that_migrated_the_database_ahead_is_read_from_its_records() {
        let at = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .ok()
                .map(|at| at.with_timezone(&Utc))
        };
        let rows = [
            (
                "MigratedBy:1900000000000: 19.0.0 ",
                at("2026-12-01T10:00:00Z"),
            ),
            (
                "MigratedBy:1950000000000:19.1.0",
                at("2026-12-02T10:00:00Z"),
            ),
            // Written at the same millisecond: the first is kept.
            (
                "MigratedBy:1950000000000:19.1.1",
                at("2026-12-02T10:00:00.000400Z"),
            ),
            // Not ahead of this release's newest migration.
            (
                "MigratedBy:1800000000000:18.8.0",
                at("2026-12-03T10:00:00Z"),
            ),
            // No version, or none that can be named.
            (
                "MigratedBy:1990000000000:unknown",
                at("2026-12-04T10:00:00Z"),
            ),
            (
                "MigratedBy:1990000000000:19.2.0\n",
                at("2026-12-04T10:00:00Z"),
            ),
            ("MigratedBy:123:19.3.0", at("2026-12-04T10:00:00Z")),
            ("MigratedBy:1990000000000:19.4.0", None),
            ("SomeDataMigration", at("2026-12-05T10:00:00Z")),
        ];
        let latest = migrated_by_ahead(
            rows.iter().map(|(name, at)| (*name, *at)),
            1_800_000_000_000,
        );
        assert_eq!(
            latest.map(|(version, at)| (version, at.to_rfc3339())),
            Some((
                "19.1.0".to_string(),
                "2026-12-02T10:00:00+00:00".to_string()
            ))
        );
        let first = migrated_by_ahead(rows.iter().take(1).map(|(name, at)| (*name, *at)), 1);
        assert_eq!(
            first.map(|(version, _)| version),
            Some("19.0.0".to_string())
        );
        assert_eq!(
            migrated_by_ahead(
                rows.iter().map(|(name, at)| (*name, *at)),
                1_999_999_999_999
            ),
            None
        );
    }

    #[test]
    fn a_migration_fix_names_the_migrate_job_only_on_kubernetes_with_one() {
        let compose = migration_fix_on(InstallKind::DockerCompose, None, "18.8.0");
        assert_eq!(compose.install_kind, Some(InstallKind::DockerCompose));
        assert!(compose.values.is_empty());

        // On Kubernetes without a migrate Job, the fix for any install.
        let no_job = migration_fix_on(InstallKind::Kubernetes, None, "18.8.0");
        assert_eq!(no_job.install_kind, Some(InstallKind::Unknown));

        let env = EnvSource::from_pairs([
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
            ("HELM_RELEASE_NAME", "oneuptime"),
            ("POD_NAMESPACE", "Not A Name"),
        ]);
        let job = MigrateJob::from_env(&env);
        assert_eq!(
            job,
            Some(MigrateJob {
                release: Some("oneuptime".to_string()),
                namespace: None,
            })
        );
        let with_job = migration_fix_on(InstallKind::Kubernetes, job.as_ref(), "18.8.0");
        assert_eq!(with_job.install_kind, Some(InstallKind::Kubernetes));
        assert_eq!(
            with_job.values,
            vec![
                ("release".to_string(), "oneuptime".to_string()),
                ("namespace".to_string(), "<namespace>".to_string()),
                ("chartVersion".to_string(), "18.8.0".to_string()),
            ]
        );
        // Its fix has every placeholder filled.
        let built = finding(
            "migrations-pending",
            InstallationHealthLevel::Warn,
            InstallKind::Kubernetes,
        )
        .value("count", "2")
        .value("release", "oneuptime")
        .value("namespace", "<namespace>")
        .value("chartVersion", "18.8.0")
        .build();
        assert!(built.fix_sentence.is_some_and(|fix| !fix.contains("{{")));

        // The app runs the migrations itself unless told it does not.
        assert_eq!(
            MigrateJob::from_env(&EnvSource::from_pairs([(
                "RUN_DATABASE_MIGRATIONS_ON_BOOT",
                "FALSE"
            )])),
            None
        );
        assert_eq!(MigrateJob::from_env(&EnvSource::new()), None);
    }
}
