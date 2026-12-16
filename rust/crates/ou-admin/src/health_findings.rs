//! Live PostgreSQL, ClickHouse, Valkey, Migration, Queue, Worker, and Probe
//! installation health evaluator ([`PgInstallationHealthFindings`]), implementing
//! [`InstallationHealthFindings`] for `GET /status/health` and backing
//! `GET /api/admin/health`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_jobs::{
    PgJobQueue, QueueWorkerRelease, OVERDUE_SCHEDULED_JOB_AFTER, QUEUE_WORKER_HEARTBEAT_PREFIX,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row as _};
use url::Url;

use crate::status_health::{
    judge_status_health, InstallationHealthFinding, InstallationHealthFindings,
    InstallationHealthLevel, StatusHealth,
};

/// Default queued job backlog threshold that raises a `Warn` finding.
pub const DEFAULT_QUEUE_BACKLOG_WARN_THRESHOLD: u64 = 1_000;
/// Default queued job backlog threshold that raises a critical `Fix` finding.
pub const DEFAULT_QUEUE_BACKLOG_FIX_THRESHOLD: u64 = 10_000;
/// Default dead-lettered job count (last hour) that raises a critical `Fix` finding.
pub const DEFAULT_DEAD_LETTER_FIX_THRESHOLD: u64 = 100;
/// Default ClickHouse disk fullness % that raises a `Warn` finding.
pub const DEFAULT_DISK_WARN_PERCENT: f64 = 80.0;
/// Default ClickHouse disk fullness % that raises a critical `Fix` finding.
pub const DEFAULT_DISK_FIX_PERCENT: f64 = 90.0;
/// Alive window for global probes before considered disconnected (5 minutes).
pub const GLOBAL_PROBE_ALIVE_WINDOW_SECS: i64 = 300;
/// Cache key storing the latest `SelfHeartbeat:Send` attempt JSON.
pub const SELF_HEARTBEAT_CACHE_KEY: &str = "self-heartbeat-last-attempt";
/// Canonical queue naming order (`QueueWorkersHealth.ts`).
const QUEUE_PRIORITY_ORDER: &[&str] = &[
    "WorkerCritical",
    "WorkerNotifications",
    "Worker",
    "RecordCreatedFollowUp",
    "MonitorIngest",
];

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

/// Threshold configuration for [`PgInstallationHealthFindings`].
#[derive(Debug, Clone)]
pub struct HealthThresholds {
    /// Queued job backlog warning threshold.
    pub queue_backlog_warn: u64,
    /// Queued job backlog critical (`Fix`) threshold.
    pub queue_backlog_fix: u64,
    /// Dead-lettered jobs in last hour critical (`Fix`) threshold.
    pub dead_letter_fix: u64,
    /// ClickHouse disk usage % warning threshold.
    pub disk_warn_percent: f64,
    /// ClickHouse disk usage % critical (`Fix`) threshold.
    pub disk_fix_percent: f64,
    /// Optional expected release/migration version to compare with `"GlobalConfig"."lastMigratedVersion"`.
    pub expected_migrated_version: Option<String>,
}

impl Default for HealthThresholds {
    fn default() -> Self {
        Self {
            queue_backlog_warn: DEFAULT_QUEUE_BACKLOG_WARN_THRESHOLD,
            queue_backlog_fix: DEFAULT_QUEUE_BACKLOG_FIX_THRESHOLD,
            dead_letter_fix: DEFAULT_DEAD_LETTER_FIX_THRESHOLD,
            disk_warn_percent: DEFAULT_DISK_WARN_PERCENT,
            disk_fix_percent: DEFAULT_DISK_FIX_PERCENT,
            expected_migrated_version: None,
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

/// Detailed installation health finding returned on `/api/admin/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailedHealthFinding {
    /// Stable kebab-case finding ID.
    pub id: String,
    /// Severity level (`fix`, `warn`, `info`).
    pub level: InstallationHealthLevel,
    /// Subsystem component (`postgres`, `clickhouse`, `valkey`, `migrations`, `queues`, `probes`).
    pub component: String,
    /// Human-readable description of the finding.
    pub message: String,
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
#[derive(Debug, Clone, Serialize, Deserialize)]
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

/// Complete structured health report returned by [`PgInstallationHealthFindings::evaluate_detailed`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallationHealthReport {
    /// Overall health classification (`healthy`, `degraded`, `unhealthy`).
    pub status: OverallHealthStatus,
    /// External monitor summary status (`ok` / `degraded`).
    pub status_health: StatusHealth,
    /// Timestamp when the evaluation completed.
    pub checked_at: DateTime<Utc>,
    /// All evaluated findings.
    pub findings: Vec<DetailedHealthFinding>,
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
}

/// Real installation health evaluator inspecting PostgreSQL, ClickHouse, Valkey,
/// migrations, `ou_jobs` queue backlog / dead letters, worker leases, and probes.
#[derive(Clone)]
pub struct PgInstallationHealthFindings {
    pool: PgPool,
    clickhouse: Option<Arc<ClickHouseClient>>,
    cache: Option<Arc<dyn CacheBackend>>,
    thresholds: HealthThresholds,
    monitored_queues: Vec<String>,
    self_heartbeat_host: Option<String>,
}

impl std::fmt::Debug for PgInstallationHealthFindings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgInstallationHealthFindings")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("thresholds", &self.thresholds)
            .field("monitored_queues", &self.monitored_queues)
            .field("self_heartbeat_host", &self.self_heartbeat_host)
            .finish_non_exhaustive()
    }
}

impl PgInstallationHealthFindings {
    /// Builds an evaluator backed by PostgreSQL `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            clickhouse: None,
            cache: None,
            thresholds: HealthThresholds::default(),
            monitored_queues: Vec::new(),
            self_heartbeat_host: None,
        }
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

    /// Customizes warning and critical (`Fix`) thresholds.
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

    /// Runs all health probes concurrently and builds a full [`InstallationHealthReport`].
    pub async fn evaluate_detailed(&self) -> InstallationHealthReport {
        let mut findings = Vec::new();

        // 1. PostgreSQL connectivity & basic telemetry
        let pg_start = Instant::now();
        let pg_ping = sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&self.pool)
            .await;
        let pg_latency_ms = u64::try_from(pg_start.elapsed().as_millis()).unwrap_or(0);
        let postgres = match pg_ping {
            Ok(_) => {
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
                findings.push(DetailedHealthFinding {
                    id: "postgres-unreachable".to_string(),
                    level: InstallationHealthLevel::Fix,
                    component: "postgres".to_string(),
                    message: format!("PostgreSQL did not answer ping: {err}"),
                });
                PostgresHealthStatus {
                    reachable: false,
                    latency_ms: pg_latency_ms,
                    active_connections: None,
                    server_version: None,
                    error: Some(err.to_string()),
                }
            }
        };

        // 2. ClickHouse connectivity & disk fullness
        let clickhouse = self.check_clickhouse(&mut findings).await;

        // 3. Valkey connectivity
        let valkey = self.check_valkey(&mut findings).await;

        // 4. Migrations, queues, workers, probes (only if Postgres is reachable)
        let (migrations, queues, workers, probes) = if postgres.reachable {
            let migrations = self.check_migrations(&mut findings).await;
            let queues = self.check_queues(&mut findings).await;
            let workers = self.check_workers().await;
            let probes = self.check_probes(&mut findings).await;
            (migrations, queues, workers, probes)
        } else {
            (
                MigrationHealthStatus {
                    table_present: false,
                    applied_count: 0,
                    latest_migration: None,
                    last_migrated_version: None,
                },
                QueueHealthStatus::default(),
                WorkerHealthStatus::default(),
                ProbeFleetHealthStatus::default(),
            )
        };

        // 5. External self-heartbeat check (if SELF_HEARTBEAT_URL is configured)
        let self_heartbeat = self.check_self_heartbeat(&mut findings).await;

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
            postgres,
            clickhouse,
            valkey,
            migrations,
            queues,
            workers,
            probes,
            self_heartbeat,
        }
    }

    async fn check_self_heartbeat(
        &self,
        findings: &mut Vec<DetailedHealthFinding>,
    ) -> Option<InstallationHealthSelfHeartbeat> {
        let host = self.self_heartbeat_host.as_ref()?;
        let last_attempt = match self.cache.as_ref() {
            Some(cache) => cache
                .get(SELF_HEARTBEAT_CACHE_KEY)
                .await
                .ok()
                .flatten()
                .and_then(|raw| parse_self_heartbeat_attempt(&raw)),
            None => None,
        };
        if let Some(ref attempt) = last_attempt {
            if !is_self_heartbeat_taken(attempt) {
                let message = match attempt.status_code {
                    Some(code) => format!(
                        "The heartbeat URL answered {code} at {}, so whoever watches this server from outside does not hear from it.",
                        attempt.at
                    ),
                    None => format!(
                        "The heartbeat URL did not answer at {}, so whoever watches this server from outside does not hear from it.",
                        attempt.at
                    ),
                };
                findings.push(DetailedHealthFinding {
                    id: "self-heartbeat-not-taken".to_string(),
                    level: InstallationHealthLevel::Warn,
                    component: "heartbeat".to_string(),
                    message,
                });
            }
        }
        Some(InstallationHealthSelfHeartbeat {
            host: host.clone(),
            last_attempt,
        })
    }

    async fn check_clickhouse(
        &self,
        findings: &mut Vec<DetailedHealthFinding>,
    ) -> ClickHouseHealthStatus {
        let Some(ref ch) = self.clickhouse else {
            return ClickHouseHealthStatus {
                configured: false,
                reachable: false,
                latency_ms: None,
                disks: Vec::new(),
                error: None,
            };
        };

        let start = Instant::now();
        match ch.ping().await {
            Ok(()) => {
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
                if let Ok(rows) = ch
                    .query_json_rows::<DiskRow>(
                        "SELECT name, free_space, total_space FROM system.disks",
                    )
                    .await
                {
                    for row in rows {
                        let free = parse_u64(&row.free_space);
                        let total = parse_u64(&row.total_space);
                        let used_percent = if total > 0 {
                            let used = total.saturating_sub(free);
                            ((used as f64) / (total as f64)) * 100.0
                        } else {
                            0.0
                        };
                        if used_percent >= self.thresholds.disk_fix_percent {
                            findings.push(DetailedHealthFinding {
                                id: "clickhouse-disk-critical".to_string(),
                                level: InstallationHealthLevel::Fix,
                                component: "clickhouse".to_string(),
                                message: format!(
                                    "ClickHouse disk `{}` is {:.1}% full (threshold {:.0}%).",
                                    row.name, used_percent, self.thresholds.disk_fix_percent
                                ),
                            });
                        } else if used_percent >= self.thresholds.disk_warn_percent {
                            findings.push(DetailedHealthFinding {
                                id: "clickhouse-disk-warning".to_string(),
                                level: InstallationHealthLevel::Warn,
                                component: "clickhouse".to_string(),
                                message: format!(
                                    "ClickHouse disk `{}` is {:.1}% full (warning threshold {:.0}%).",
                                    row.name, used_percent, self.thresholds.disk_warn_percent
                                ),
                            });
                        }
                        disks.push(ClickHouseDiskStatus {
                            name: row.name,
                            free_bytes: free,
                            total_bytes: total,
                            used_percent: (used_percent * 10.0).round() / 10.0,
                        });
                    }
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
                findings.push(DetailedHealthFinding {
                    id: "clickhouse-unreachable".to_string(),
                    level: InstallationHealthLevel::Fix,
                    component: "clickhouse".to_string(),
                    message: format!("ClickHouse did not answer ping: {err}"),
                });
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

    async fn check_valkey(&self, findings: &mut Vec<DetailedHealthFinding>) -> ValkeyHealthStatus {
        let Some(ref cache) = self.cache else {
            return ValkeyHealthStatus {
                configured: false,
                reachable: false,
                latency_ms: None,
                error: None,
            };
        };

        let start = Instant::now();
        match cache.get("ou-admin:health-ping").await {
            Ok(_) => ValkeyHealthStatus {
                configured: true,
                reachable: true,
                latency_ms: Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(0)),
                error: None,
            },
            Err(err) => {
                findings.push(DetailedHealthFinding {
                    id: "valkey-unreachable".to_string(),
                    level: InstallationHealthLevel::Fix,
                    component: "valkey".to_string(),
                    message: format!("Valkey did not answer health probe: {err}"),
                });
                ValkeyHealthStatus {
                    configured: true,
                    reachable: false,
                    latency_ms: Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(0)),
                    error: Some(err.to_string()),
                }
            }
        }
    }

    async fn check_migrations(
        &self,
        findings: &mut Vec<DetailedHealthFinding>,
    ) -> MigrationHealthStatus {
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

        let table_name: Option<String> = sqlx::query_scalar(
            r#"
            SELECT table_name
            FROM information_schema.tables
            WHERE table_schema = 'public'
              AND table_name IN ('ou_schema_migrations', 'migrations', 'typeorm_migrations', '_sqlx_migrations')
            ORDER BY CASE table_name
                WHEN 'ou_schema_migrations' THEN 1
                WHEN 'migrations' THEN 2
                WHEN 'typeorm_migrations' THEN 3
                ELSE 4
            END
            LIMIT 1
            "#,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let (table_present, applied_count, latest_migration) = match table_name.as_deref() {
            Some("ou_schema_migrations") => {
                let count =
                    sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "ou_schema_migrations""#)
                        .fetch_one(&self.pool)
                        .await
                        .unwrap_or(0);
                let latest = sqlx::query_scalar::<_, String>(
                    r#"SELECT "version"::text FROM "ou_schema_migrations" ORDER BY "applied_at" DESC, "version" DESC LIMIT 1"#,
                )
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
                (true, u64::try_from(count.max(0)).unwrap_or(0), latest)
            }
            Some("migrations") => {
                let count = sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "migrations""#)
                    .fetch_one(&self.pool)
                    .await
                    .unwrap_or(0);
                let latest = sqlx::query_scalar::<_, String>(
                    r#"SELECT "name" FROM "migrations" ORDER BY "id" DESC LIMIT 1"#,
                )
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
                (true, u64::try_from(count.max(0)).unwrap_or(0), latest)
            }
            Some("typeorm_migrations") => {
                let count =
                    sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "typeorm_migrations""#)
                        .fetch_one(&self.pool)
                        .await
                        .unwrap_or(0);
                let latest = sqlx::query_scalar::<_, String>(
                    r#"SELECT "name" FROM "typeorm_migrations" ORDER BY "id" DESC LIMIT 1"#,
                )
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
                (true, u64::try_from(count.max(0)).unwrap_or(0), latest)
            }
            Some("_sqlx_migrations") => {
                let count =
                    sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "_sqlx_migrations""#)
                        .fetch_one(&self.pool)
                        .await
                        .unwrap_or(0);
                let latest = sqlx::query_scalar::<_, String>(
                    r#"SELECT "description" FROM "_sqlx_migrations" ORDER BY "version" DESC LIMIT 1"#,
                )
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
                (true, u64::try_from(count.max(0)).unwrap_or(0), latest)
            }
            _ => (false, 0, None),
        };

        if let Some(ref expected) = self.thresholds.expected_migrated_version {
            if last_migrated_version.as_deref() != Some(expected.as_str()) {
                findings.push(DetailedHealthFinding {
                    id: "postgres-migrations-pending".to_string(),
                    level: InstallationHealthLevel::Fix,
                    component: "migrations".to_string(),
                    message: format!(
                        "Database lastMigratedVersion is {}, expected {expected}.",
                        last_migrated_version.as_deref().unwrap_or("unset")
                    ),
                });
            }
        }

        MigrationHealthStatus {
            table_present,
            applied_count,
            latest_migration,
            last_migrated_version,
        }
    }

    async fn check_queues(&self, findings: &mut Vec<DetailedHealthFinding>) -> QueueHealthStatus {
        let has_ou_jobs: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM information_schema.tables
                WHERE table_schema = 'public' AND table_name = 'ou_jobs'
            )
            "#,
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);

        if !has_ou_jobs {
            return QueueHealthStatus::default();
        }

        let mut status = QueueHealthStatus {
            table_present: true,
            ..QueueHealthStatus::default()
        };

        if let Ok(rows) = sqlx::query(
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
            for row in rows {
                let queue: String = row.try_get("queue").unwrap_or_default();
                let queued = u64::try_from(row.try_get::<i64, _>("queued_cnt").unwrap_or(0).max(0))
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
                        dead_lettered_last_hour: 0,
                        workers: None,
                        worker_releases: Vec::new(),
                        overdue: None,
                    },
                );
            }
        }

        let has_dlq: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM information_schema.tables
                WHERE table_schema = 'public' AND table_name = 'ou_job_dead_letters'
            )
            "#,
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);

        if has_dlq {
            if let Ok(rows) = sqlx::query(
                r#"
                SELECT "queue", COUNT(*) AS dlq_cnt
                FROM "ou_job_dead_letters"
                WHERE "failed_at" >= NOW() - INTERVAL '1 hour'
                GROUP BY "queue"
                "#,
            )
            .fetch_all(&self.pool)
            .await
            {
                for row in rows {
                    let queue: String = row.try_get("queue").unwrap_or_default();
                    let dlq = u64::try_from(row.try_get::<i64, _>("dlq_cnt").unwrap_or(0).max(0))
                        .unwrap_or(0);
                    status.dead_lettered_last_hour =
                        status.dead_lettered_last_hour.saturating_add(dlq);
                    status
                        .by_queue
                        .entry(queue)
                        .or_default()
                        .dead_lettered_last_hour = dlq;
                }
            }
        }

        if status.queued >= self.thresholds.queue_backlog_fix {
            findings.push(DetailedHealthFinding {
                id: "queue-backlog-critical".to_string(),
                level: InstallationHealthLevel::Fix,
                component: "queues".to_string(),
                message: format!(
                    "Background job queue backlog is {} (critical threshold {}).",
                    status.queued, self.thresholds.queue_backlog_fix
                ),
            });
        } else if status.queued >= self.thresholds.queue_backlog_warn {
            findings.push(DetailedHealthFinding {
                id: "queue-backlog-high".to_string(),
                level: InstallationHealthLevel::Warn,
                component: "queues".to_string(),
                message: format!(
                    "Background job queue backlog is {} (warning threshold {}).",
                    status.queued, self.thresholds.queue_backlog_warn
                ),
            });
        }

        if status.dead_lettered_last_hour >= self.thresholds.dead_letter_fix {
            findings.push(DetailedHealthFinding {
                id: "queue-dead-letters-critical".to_string(),
                level: InstallationHealthLevel::Fix,
                component: "queues".to_string(),
                message: format!(
                    "{} background jobs dead-lettered in the last hour (critical threshold {}).",
                    status.dead_lettered_last_hour, self.thresholds.dead_letter_fix
                ),
            });
        } else if status.dead_lettered_last_hour > 0 {
            findings.push(DetailedHealthFinding {
                id: "queue-dead-letters".to_string(),
                level: InstallationHealthLevel::Warn,
                component: "queues".to_string(),
                message: format!(
                    "{} background jobs dead-lettered in the last hour.",
                    status.dead_lettered_last_hour
                ),
            });
        }

        let has_cron_leases: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM information_schema.tables
                WHERE table_schema = 'public' AND table_name = 'ou_cron_leases'
            )
            "#,
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);

        if has_cron_leases {
            let mut liveness_queues: BTreeSet<String> =
                self.monitored_queues.iter().cloned().collect();
            for q in status.by_queue.keys() {
                liveness_queues.insert(q.clone());
            }
            if !liveness_queues.is_empty() {
                let ordered: Vec<String> = liveness_queues.into_iter().collect();
                let refs: Vec<&str> = ordered.iter().map(String::as_str).collect();
                if let Ok(snapshots) = PgJobQueue::new(self.pool.clone())
                    .queue_liveness(&refs, Utc::now(), OVERDUE_SCHEDULED_JOB_AFTER)
                    .await
                {
                    let mut without_workers: Vec<String> = Vec::new();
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

                    if !without_workers.is_empty() {
                        without_workers.sort_by_key(|name| {
                            QUEUE_PRIORITY_ORDER
                                .iter()
                                .position(|p| p == name)
                                .unwrap_or(QUEUE_PRIORITY_ORDER.len())
                        });
                        let has_critical = without_workers.iter().any(|q| q == "WorkerCritical");
                        let has_notifications =
                            without_workers.iter().any(|q| q == "WorkerNotifications");
                        let level = if has_critical || has_notifications {
                            InstallationHealthLevel::Fix
                        } else {
                            InstallationHealthLevel::Warn
                        };
                        let joined = without_workers.join(", ");
                        let detail = if has_critical {
                            "On-call paging, escalations and heartbeat checks are not running."
                        } else if has_notifications {
                            "Subscriber notifications, reports and digests are not sent."
                        } else {
                            "Their jobs wait, and none runs."
                        };
                        findings.push(DetailedHealthFinding {
                            id: "no-queue-workers".to_string(),
                            level,
                            component: "queues".to_string(),
                            message: format!(
                                "No server takes jobs from these queues: {joined}. {detail}"
                            ),
                        });
                    }

                    if let Some((queue, count)) = worst_overdue {
                        let noun = if count == 1 {
                            "scheduled job"
                        } else {
                            "scheduled jobs"
                        };
                        findings.push(DetailedHealthFinding {
                            id: "scheduled-jobs-overdue".to_string(),
                            level: InstallationHealthLevel::Warn,
                            component: "queues".to_string(),
                            message: format!(
                                "The {queue} queue has {count} {noun} due more than five minutes ago, so no server is taking its jobs."
                            ),
                        });
                    }
                }
            }
        }

        status
    }

    async fn check_workers(&self) -> WorkerHealthStatus {
        let has_cron_leases: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM information_schema.tables
                WHERE table_schema = 'public' AND table_name = 'ou_cron_leases'
            )
            "#,
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false);

        if !has_cron_leases {
            return WorkerHealthStatus::default();
        }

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

    async fn check_probes(
        &self,
        findings: &mut Vec<DetailedHealthFinding>,
    ) -> ProbeFleetHealthStatus {
        let cutoff = Utc::now() - ChronoDuration::seconds(GLOBAL_PROBE_ALIVE_WINDOW_SECS);
        let row = sqlx::query(
            r#"
            SELECT
                COUNT(*) FILTER (WHERE "isGlobalProbe" = true) AS global_total,
                COUNT(*) FILTER (
                    WHERE "isGlobalProbe" = true
                      AND LOWER(COALESCE("connectionStatus", '')) = 'connected'
                      AND ("lastAlive" IS NULL OR "lastAlive" >= $1)
                ) AS global_connected,
                COUNT(*) FILTER (WHERE "isGlobalProbe" = false) AS project_total,
                COUNT(*) FILTER (
                    WHERE "isGlobalProbe" = false
                      AND LOWER(COALESCE("connectionStatus", '')) = 'connected'
                ) AS project_connected
            FROM "Probe"
            WHERE "deletedAt" IS NULL
            "#,
        )
        .bind(cutoff)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let Some(row) = row else {
            return ProbeFleetHealthStatus::default();
        };

        let global_total =
            u64::try_from(row.try_get::<i64, _>("global_total").unwrap_or(0).max(0)).unwrap_or(0);
        let global_connected = u64::try_from(
            row.try_get::<i64, _>("global_connected")
                .unwrap_or(0)
                .max(0),
        )
        .unwrap_or(0);
        let project_total =
            u64::try_from(row.try_get::<i64, _>("project_total").unwrap_or(0).max(0)).unwrap_or(0);
        let project_connected = u64::try_from(
            row.try_get::<i64, _>("project_connected")
                .unwrap_or(0)
                .max(0),
        )
        .unwrap_or(0);

        if global_total > 0 && global_connected == 0 {
            findings.push(DetailedHealthFinding {
                id: "global-probes-disconnected".to_string(),
                level: InstallationHealthLevel::Fix,
                component: "probes".to_string(),
                message: format!("All {global_total} global probe(s) are disconnected or silent."),
            });
        } else if global_total > global_connected {
            findings.push(DetailedHealthFinding {
                id: "global-probe-disconnected".to_string(),
                level: InstallationHealthLevel::Warn,
                component: "probes".to_string(),
                message: format!(
                    "{} of {} global probe(s) are disconnected.",
                    global_total - global_connected,
                    global_total
                ),
            });
        }

        ProbeFleetHealthStatus {
            global_total,
            global_connected,
            project_total,
            project_connected,
        }
    }
}

#[async_trait]
impl InstallationHealthFindings for PgInstallationHealthFindings {
    async fn findings(&self) -> Result<Vec<InstallationHealthFinding>, String> {
        let report = self.evaluate_detailed().await;
        Ok(report.to_status_findings())
    }
}
