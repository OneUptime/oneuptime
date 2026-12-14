//! Live PostgreSQL, ClickHouse, Valkey, Migration, Queue, Worker, and Probe
//! installation health evaluator ([`PgInstallationHealthFindings`]), implementing
//! [`InstallationHealthFindings`] for `GET /status/health` and backing
//! `GET /api/admin/health`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_db_ch::ClickHouseClient;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row as _};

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

/// Per-queue backlog counters from `ou_jobs`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueBacklogEntry {
    /// Queued jobs waiting to run.
    pub queued: u64,
    /// Currently running jobs.
    pub running: u64,
    /// Jobs dead-lettered in the last hour.
    pub dead_lettered_last_hour: u64,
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
}

impl std::fmt::Debug for PgInstallationHealthFindings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgInstallationHealthFindings")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("thresholds", &self.thresholds)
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
        }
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
              AND table_name IN ('migrations', 'typeorm_migrations', '_sqlx_migrations')
            LIMIT 1
            "#,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let (table_present, applied_count, latest_migration) = match table_name.as_deref() {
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
                WHERE "dead_lettered_at" >= NOW() - INTERVAL '1 hour'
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
            r#"SELECT COUNT(*) FROM "ou_cron_leases" WHERE "lease_expires_at" > NOW()"#,
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);
        let active_workers = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(DISTINCT "holder") FROM "ou_cron_leases" WHERE "lease_expires_at" > NOW()"#,
        )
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
