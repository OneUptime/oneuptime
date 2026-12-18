//! Downtime-aware liveness, auto-archive, container-database discovery, and
//! stale-resource sweeps (`#14440` Finding 4):
//! - `DatabaseServer:DiscoverContainerDatabases`
//! - `DatabaseServer:CleanupStaleResources`
//! - `Cloud:CleanupStaleResources`
//! - `MessageQueue:CleanupStaleResources`
//! - `Rum:CleanupStaleResources`
//!
//! Uses ONE canonical set of lowercase collector statuses (`STATUS_CONNECTED`,
//! `STATUS_DISCONNECTED`), `ReceivingCoverage` gap math over `"InstanceReceivingPeriod"`
//! & `"InstanceIngestLossPeriod"`, and respects Node's exact auto-archive env vars
//! and 30-day `manuallyRestoredAt` grace windows.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Timelike as _, Utc};
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::types::{JsonValue, Uuid};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::entity_jobs::compute_entity_key;

/// Canonical lowercase collector status for reporting resources (`#14440` Finding 4).
pub const STATUS_CONNECTED: &str = "connected";
/// Canonical lowercase collector status for silent resources (`#14440` Finding 4).
pub const STATUS_DISCONNECTED: &str = "disconnected";

/// Job name for `DatabaseServer:DiscoverContainerDatabases`.
pub const DISCOVER_CONTAINER_DATABASES_JOB: &str = "DatabaseServer:DiscoverContainerDatabases";
/// Job name for `DatabaseServer:CleanupStaleResources`.
pub const DATABASE_SERVER_CLEANUP_JOB: &str = "DatabaseServer:CleanupStaleResources";
/// Job name for `Cloud:CleanupStaleResources`.
pub const CLOUD_CLEANUP_JOB: &str = "Cloud:CleanupStaleResources";
/// Job name for `MessageQueue:CleanupStaleResources`.
pub const MESSAGE_QUEUE_CLEANUP_JOB: &str = "MessageQueue:CleanupStaleResources";
/// Job name for `Rum:CleanupStaleResources`.
pub const RUM_CLEANUP_JOB: &str = "Rum:CleanupStaleResources";

const DEFAULT_COLLECTOR_STALE_MINUTES: i64 = 15;
const DATABASE_COLLECTOR_LAG_MINUTES: i64 = 7;
const DEFAULT_CLOUD_RESOURCE_DISCONNECT_MINUTES: i64 = 60;
const DEFAULT_AUTO_ARCHIVE_DAYS: i64 = 7;
/// How many days an app of App Platforms that sends nothing stays listed
/// (`DEFAULT_CLOUD_APP_RETENTION_DAYS`): a job that runs once a month keeps its row.
const DEFAULT_APP_RETENTION_DAYS: i64 = 30;
/// The minutes of an hour in whose run the apps are pruned (`isAppPruneTick`): the job runs
/// every five.
const APP_PRUNE_MINUTES: u32 = 5;
const MANUAL_RESTORE_GRACE_DAYS: i64 = 30;
const PAGE_LIMIT: i64 = 500;
const MEMBER_FRESHNESS_MINUTES: i64 = 15;

// ReceivingCoverage constants matching `ReceivingGaps.ts` / `ou-monitor/src/receiving_coverage.rs`.
const RECEIVING_GAP_THRESHOLD_MS: i64 = 90_000;
const RECONNECT_GRACE_MS: i64 = 2 * 60_000;
const OPEN_GAP_MAX_TRUST_MS: i64 = 60 * 60_000;
const MAX_LOOKBACK_EXTENSION_MS: i64 = 30 * 24 * 60 * 60_000;

/// Registers the upgraded liveness, auto-archive, and container DB discovery jobs on `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let exec = Arc::new(LivenessSweepsExecutor { deps: deps.clone() });
    for job in [
        DISCOVER_CONTAINER_DATABASES_JOB,
        DATABASE_SERVER_CLEANUP_JOB,
        CLOUD_CLEANUP_JOB,
        MESSAGE_QUEUE_CLEANUP_JOB,
        RUM_CLEANUP_JOB,
    ] {
        registry.register_job(job, Arc::clone(&exec) as Arc<dyn DomainJobExecutor>);
    }
}

#[derive(Debug, Clone)]
struct LivenessSweepsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for LivenessSweepsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            DISCOVER_CONTAINER_DATABASES_JOB => {
                discover_container_databases(&self.deps, &ctx.deadline).await?
            }
            DATABASE_SERVER_CLEANUP_JOB => {
                cleanup_stale_database_servers(&self.deps, &ctx.deadline).await?
            }
            CLOUD_CLEANUP_JOB => cleanup_stale_cloud_resources(&self.deps, &ctx.deadline).await?,
            MESSAGE_QUEUE_CLEANUP_JOB => {
                cleanup_stale_message_queues(&self.deps, &ctx.deadline).await?
            }
            RUM_CLEANUP_JOB => cleanup_stale_rum_applications(&self.deps, &ctx.deadline).await?,
            other => {
                return Err(HandlerError::Failed(format!(
                    "Unexpected job routed to LivenessSweepsExecutor: {other}"
                )));
            }
        };
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{}: processed {count} record(s).", spec.name),
        })
    }
}

// ============================================================================
// Shared Downtime-Aware ReceivingCoverage Cutoff (`ReceivingGaps.ts`)
// ============================================================================

/// Walks backwards from `now` accumulating `required_receiving_minutes` of time
/// during which OneUptime was actively receiving (skipping gaps recorded in
/// `"InstanceReceivingPeriod"` and `"InstanceIngestLossPeriod"`).
/// Fail-open: when no ledger rows exist, returns `now - required_receiving_minutes`.
pub async fn compute_receiving_silence_cutoff(
    pool: &PgPool,
    required_receiving_minutes: i64,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let required_ms = required_receiving_minutes.max(1) * 60_000;
    let now_ms = now.timestamp_millis();
    let horizon = now - ChronoDuration::days(35);

    let periods: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "startedAt", "lastReceivingAt"
           FROM "InstanceReceivingPeriod"
           WHERE "deletedAt" IS NULL
             AND "lastReceivingAt" >= $1
           ORDER BY "startedAt" ASC
           LIMIT 10000"#,
    )
    .bind(horizon)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let losses: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "startedAt", "lastLostAt"
           FROM "InstanceIngestLossPeriod"
           WHERE "deletedAt" IS NULL
             AND "lastLostAt" >= $1
           ORDER BY "startedAt" ASC
           LIMIT 10000"#,
    )
    .bind(horizon)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut raw_gaps: Vec<(i64, i64)> = Vec::new();
    if !periods.is_empty() {
        let mut merged: Vec<(i64, i64)> = Vec::new();
        for (s, e) in periods {
            let sm = s.timestamp_millis().min(now_ms);
            let em = e.timestamp_millis().max(sm).min(now_ms);
            if let Some(prev) = merged.last_mut() {
                if sm - prev.1 <= RECEIVING_GAP_THRESHOLD_MS {
                    prev.1 = prev.1.max(em);
                    continue;
                }
            }
            merged.push((sm, em));
        }
        for pair in merged.windows(2) {
            let gap_start = pair[0].1;
            let gap_end = (pair[1].0 + RECONNECT_GRACE_MS).min(now_ms);
            if gap_end > gap_start {
                raw_gaps.push((gap_start, gap_end));
            }
        }
        if let Some(&(_, last_end)) = merged.last() {
            if now_ms - last_end > RECEIVING_GAP_THRESHOLD_MS {
                let open_end = now_ms.min(last_end + OPEN_GAP_MAX_TRUST_MS);
                if open_end > last_end {
                    raw_gaps.push((last_end, open_end));
                }
            }
        }
    }
    for (s, e) in losses {
        let sm = s.timestamp_millis().min(now_ms);
        let em = e.timestamp_millis().max(sm).min(now_ms);
        if em > sm {
            raw_gaps.push((sm, em));
        }
    }

    // Merge overlapping gaps.
    raw_gaps.sort_unstable_by_key(|(s, _)| *s);
    let mut gaps: Vec<(i64, i64)> = Vec::new();
    for (s, e) in raw_gaps {
        if let Some(prev) = gaps.last_mut() {
            if s <= prev.1 {
                prev.1 = prev.1.max(e);
                continue;
            }
        }
        gaps.push((s, e));
    }

    // Walk backwards from `now_ms`, subtracting gaps until we accumulate `required_ms`.
    let floor_ms = now_ms - required_ms - MAX_LOOKBACK_EXTENSION_MS;
    let mut remaining = required_ms;
    let mut cursor = now_ms;
    for &(gs, ge) in gaps.iter().rev() {
        if ge <= floor_ms || gs >= cursor {
            continue;
        }
        let clamped_ge = ge.min(cursor);
        let clamped_gs = gs.max(floor_ms);
        let receiving_after_gap = cursor - clamped_ge;
        if receiving_after_gap >= remaining {
            cursor -= remaining;
            remaining = 0;
            break;
        }
        remaining -= receiving_after_gap;
        cursor = clamped_gs;
    }
    if remaining > 0 {
        cursor = (cursor - remaining).max(floor_ms);
    }

    DateTime::from_timestamp_millis(cursor)
        .unwrap_or_else(|| now - ChronoDuration::minutes(required_receiving_minutes))
}

fn read_positive_env_i64(deps: &ExecutorDeps, key: &str, default: i64) -> i64 {
    deps.env
        .get_non_empty(key)
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}

/// Reads an auto-archive days setting where `0` explicitly disables auto-archiving.
fn read_auto_archive_days(deps: &ExecutorDeps, key: &str, default: i64) -> Option<i64> {
    match deps.env.get_non_empty(key) {
        Some(raw) => match raw.trim().parse::<i64>() {
            Ok(0) => None,
            Ok(n) if n > 0 => Some(n),
            _ => Some(default),
        },
        None => Some(default),
    }
}

fn slugify(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(100));
    let mut prev_dash = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 90 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        format!("db-{}", Uuid::new_v4().simple())
    } else {
        trimmed.to_string()
    }
}

// ============================================================================
// 1. DatabaseServer:DiscoverContainerDatabases
// ============================================================================

/// Classifies a container image reference into a canonical OneUptime `dbSystem` slug
/// (`DatabaseContainerClassifier.ts`).
pub fn classify_database_image(image: &str) -> Option<&'static str> {
    let trimmed = image.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip digest (`@sha256:...`) and tag (`:16-alpine`), take final path segment.
    let no_digest = trimmed.split('@').next().unwrap_or(trimmed);
    let last_segment = no_digest.rsplit('/').next().unwrap_or(no_digest);
    let repo = last_segment
        .split(':')
        .next()
        .unwrap_or(last_segment)
        .to_ascii_lowercase();

    // Ignore obvious non-database exporters / clients / sidecars.
    if repo.contains("exporter")
        || repo.contains("backup")
        || repo.contains("operator")
        || repo.contains("proxy")
        || repo.contains("pgbouncer")
        || repo.contains("pgpool")
        || repo.contains("admin")
        || repo.contains("migrate")
        || repo.contains("flyway")
        || repo.contains("liquibase")
    {
        return None;
    }

    match repo.as_str() {
        "postgres" | "postgresql" | "postgis" | "timescaledb" | "timescaledb-ha" | "pgvector"
        | "bitnami-postgresql" | "cloudnative-pg" => Some("postgresql"),
        "cockroach" | "cockroachdb" => Some("cockroachdb"),
        "mysql" | "mysql-server" | "percona" | "percona-server" => Some("mysql"),
        "mariadb" => Some("mariadb"),
        "mongo" | "mongodb" | "mongodb-community-server" | "percona-server-mongodb" => {
            Some("mongodb")
        }
        "redis" | "redis-stack" | "redis-stack-server" => Some("redis"),
        "valkey" | "dragonfly" | "keydb" => Some("valkey"),
        "clickhouse-server" | "clickhouse" => Some("clickhouse"),
        "elasticsearch" => Some("elasticsearch"),
        "opensearch" => Some("opensearch"),
        "cassandra" => Some("cassandra"),
        "scylla" | "scylladb" => Some("cassandra"),
        "mssql-server" | "sql-server" => Some("mssql"),
        "neo4j" => Some("neo4j"),
        "memcached" => Some("memcached"),
        "influxdb" => Some("influxdb"),
        other => {
            if other.starts_with("postgres") || other.starts_with("timescaledb") {
                Some("postgresql")
            } else if other.starts_with("mariadb") {
                Some("mariadb")
            } else if other.starts_with("mysql") {
                Some("mysql")
            } else if other.starts_with("mongo") {
                Some("mongodb")
            } else if other.starts_with("valkey") {
                Some("valkey")
            } else if other.starts_with("redis") {
                Some("redis")
            } else if other.starts_with("clickhouse") {
                Some("clickhouse")
            } else if other.starts_with("elasticsearch") {
                Some("elasticsearch")
            } else if other.starts_with("opensearch") {
                Some("opensearch")
            } else {
                None
            }
        }
    }
}

fn default_port_for_db_system(db_system: &str) -> Option<i32> {
    match db_system {
        "postgresql" => Some(5432),
        "cockroachdb" => Some(26257),
        "mysql" | "mariadb" => Some(3306),
        "mongodb" => Some(27017),
        "redis" | "valkey" => Some(6379),
        "clickhouse" => Some(8123),
        "elasticsearch" | "opensearch" => Some(9200),
        "cassandra" => Some(9042),
        "mssql" => Some(1433),
        "neo4j" => Some(7687),
        "memcached" => Some(11211),
        "influxdb" => Some(8086),
        _ => None,
    }
}

fn normalize_workload_name_from_pod(
    pod_name: &str,
    owner_refs: Option<&JsonValue>,
    controller_deployment: Option<&str>,
) -> (&'static str, String) {
    if let Some(dep) = controller_deployment
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ("Deployment", dep.to_string());
    }
    if let Some(arr) = owner_refs.and_then(JsonValue::as_array) {
        for owner in arr {
            let kind = owner
                .get("kind")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .trim();
            let name = owner
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .trim();
            if !name.is_empty() {
                match kind {
                    "StatefulSet" => return ("StatefulSet", name.to_string()),
                    "DaemonSet" => return ("DaemonSet", name.to_string()),
                    "Deployment" => return ("Deployment", name.to_string()),
                    "ReplicaSet" => {
                        // Strip ReplicaSet hash suffix (`my-db-7b9c8d5f4` -> `my-db`).
                        let stem = name
                            .rsplit_once('-')
                            .map(|(head, _)| head)
                            .filter(|h| !h.is_empty())
                            .unwrap_or(name);
                        return ("Deployment", stem.to_string());
                    }
                    _ => {}
                }
            }
        }
    }
    ("Pod", pod_name.trim().to_string())
}

fn pod_database_system_from_spec(spec: Option<&JsonValue>) -> Option<&'static str> {
    let containers = spec?.as_object()?.get("containers")?.as_array()?;
    for c in containers {
        if let Some(img) = c.get("image").and_then(JsonValue::as_str) {
            if let Some(sys) = classify_database_image(img) {
                return Some(sys);
            }
        }
    }
    None
}

fn pod_is_running(phase: Option<&str>, is_ready: Option<bool>) -> bool {
    if let Some(p) = phase {
        return p.eq_ignore_ascii_case("running") || is_ready.unwrap_or(false);
    }
    is_ready.unwrap_or(true)
}

#[derive(Debug)]
struct DiscoveredDbWorkload {
    workload_identifier: String,
    database_identifier: String,
    display_name: String,
    db_system: &'static str,
    /// What found it, as Node's `DatabaseServerDiscoverySource` names it (`kubernetes`,
    /// `docker`, `podman`): the Databases list's filter, its Overview and its feed line read it.
    discovery_source: &'static str,
    k8s_cluster_id: Option<Uuid>,
    k8s_namespace: Option<String>,
    workload_kind: Option<String>,
    workload_name: Option<String>,
    docker_host_id: Option<Uuid>,
    podman_host_id: Option<Uuid>,
    instance_count: i32,
    latest_seen_at: DateTime<Utc>,
    member_keys: HashSet<String>,
}

/// The live, unarchived databases of a project that discovery made (every
/// row but those added by hand), as ou-telemetry counts them against
/// `DATABASE_SERVER_AUTO_CREATE_BUDGET`.
const COUNT_AUTO_CREATED_DATABASE_SERVERS_SQL: &str = r#"SELECT COUNT(*)::bigint FROM "DatabaseServer" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false AND COALESCE("discoverySource", '') <> 'manual'"#;

/// How many databases one run of the discovery may still create for each
/// project (`DATABASE_SERVER_AUTO_CREATE_BUDGET`, default 500, 0 none, as
/// Node's `DiscoverContainerDatabases` held it): each project counted once a
/// run, and every row the run creates added.
#[derive(Debug)]
struct DatabaseCreateBudget {
    budget: u64,
    counts: HashMap<Uuid, u64>,
    said: HashSet<Uuid>,
}

impl DatabaseCreateBudget {
    fn from_env(deps: &ExecutorDeps) -> Self {
        let mut warnings = Vec::new();
        let budget = deps.env.parse_int(
            "DATABASE_SERVER_AUTO_CREATE_BUDGET",
            500,
            Some(0),
            None,
            &mut warnings,
        );
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        Self {
            budget: u64::try_from(budget).unwrap_or(500),
            counts: HashMap::new(),
            said: HashSet::new(),
        }
    }

    /// Whether the run may create another database for `project_id`; says,
    /// once a run a project, when it may not.
    async fn allows(&mut self, pool: &PgPool, project_id: Uuid) -> Result<bool, HandlerError> {
        if self.budget == 0 {
            return Ok(false);
        }
        let count = match self.counts.get(&project_id) {
            Some(count) => *count,
            None => {
                let count: i64 = sqlx::query_scalar(COUNT_AUTO_CREATED_DATABASE_SERVERS_SQL)
                    .bind(project_id)
                    .fetch_one(pool)
                    .await
                    .map_err(failed)?;
                let count = u64::try_from(count).unwrap_or(0);
                self.counts.insert(project_id, count);
                count
            }
        };
        let allows = count < self.budget;
        if !allows && self.said.insert(project_id) {
            tracing::warn!(
                %project_id,
                "Project {project_id} reached its auto-create budget (DATABASE_SERVER_AUTO_CREATE_BUDGET={}); the databases found in its containers are not added. Raise the budget, or archive databases it no longer needs.",
                self.budget
            );
        }
        Ok(allows)
    }

    /// The run created a database for `project_id`.
    fn created(&mut self, project_id: Uuid) {
        if let Some(count) = self.counts.get_mut(&project_id) {
            *count = count.saturating_add(1);
        }
    }
}

async fn upsert_discovered_database_workload(
    pool: &PgPool,
    project_id: Uuid,
    w: &DiscoveredDbWorkload,
    now: DateTime<Utc>,
    budget: &mut DatabaseCreateBudget,
) -> Result<u64, HandlerError> {
    let mut keys: Vec<String> = w.member_keys.iter().cloned().collect();
    keys.sort();
    let member_keys_json = JsonValue::Array(keys.into_iter().map(JsonValue::String).collect());

    let updated = sqlx::query(
        r#"UPDATE "DatabaseServer"
           SET "workloadLastSeenAt" = GREATEST(COALESCE("workloadLastSeenAt", $3), $3),
               "lastSeenAt" = GREATEST(COALESCE("lastSeenAt", $3), $3),
               "instanceCount" = $4,
               "memberEntityKeys" = $5::jsonb,
               "dbSystem" = CASE WHEN "dbSystemSource" = 'manual' THEN "dbSystem" ELSE $6 END,
               "kubernetesClusterId" = COALESCE($7, "kubernetesClusterId"),
               "kubernetesNamespace" = COALESCE($8, "kubernetesNamespace"),
               "workloadKind" = COALESCE($9, "workloadKind"),
               "workloadName" = COALESCE($10, "workloadName"),
               "dockerHostId" = COALESCE($11, "dockerHostId"),
               "podmanHostId" = COALESCE($12, "podmanHostId"),
               "updatedAt" = $13
           WHERE "projectId" = $1
             AND "workloadIdentifier" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&w.workload_identifier)
    .bind(w.latest_seen_at)
    .bind(w.instance_count)
    .bind(&member_keys_json)
    .bind(w.db_system)
    .bind(w.k8s_cluster_id)
    .bind(w.k8s_namespace.as_deref())
    .bind(w.workload_kind.as_deref())
    .bind(w.workload_name.as_deref())
    .bind(w.docker_host_id)
    .bind(w.podman_host_id)
    .bind(now)
    .execute(pool)
    .await
    .map_err(failed)?;

    if updated.rows_affected() > 0 {
        return Ok(updated.rows_affected());
    }

    // Only create brand-new DatabaseServer rows when there is at least 1 running member.
    if w.instance_count <= 0 {
        return Ok(0);
    }
    if !budget.allows(pool, project_id).await? {
        return Ok(0);
    }

    let id = Uuid::new_v4();
    let display: String = w.display_name.chars().take(100).collect();
    let slug = format!("{}-{}", slugify(&display), &id.simple().to_string()[..8]);
    let port = default_port_for_db_system(w.db_system);

    // The row's id: the new one when it was added, the one already there when not.
    let written: Option<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "DatabaseServer" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "databaseIdentifier", "workloadIdentifier",
               "dbSystem", "dbSystemSource", "serverPort", "discoverySource",
               "kubernetesClusterId", "kubernetesNamespace",
               "workloadKind", "workloadName",
               "dockerHostId", "podmanHostId",
               "memberEntityKeys", "instanceCount",
               "workloadLastSeenAt", "lastSeenAt",
               "isArchived", "createdByActorType"
           ) VALUES (
               $1, $17, $17, 1, $2,
               $3, $4, $5, $6,
               $7, 'image', $8, $9,
               $10, $11,
               $12, $13,
               $14, $15,
               $16::jsonb, $18,
               $19, $19,
               FALSE, 'System'
           )
           ON CONFLICT ("projectId", "databaseIdentifier") DO UPDATE
           SET "workloadIdentifier" = COALESCE("DatabaseServer"."workloadIdentifier", EXCLUDED."workloadIdentifier"),
               "workloadLastSeenAt" = GREATEST(COALESCE("DatabaseServer"."workloadLastSeenAt", EXCLUDED."workloadLastSeenAt"), EXCLUDED."workloadLastSeenAt"),
               "lastSeenAt" = GREATEST(COALESCE("DatabaseServer"."lastSeenAt", EXCLUDED."lastSeenAt"), EXCLUDED."lastSeenAt"),
               "instanceCount" = EXCLUDED."instanceCount",
               "memberEntityKeys" = EXCLUDED."memberEntityKeys",
               "updatedAt" = EXCLUDED."updatedAt"
           RETURNING "_id""#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&display)
    .bind(&slug)
    .bind(&w.database_identifier)
    .bind(&w.workload_identifier)
    .bind(w.db_system)
    .bind(port)
    .bind(w.discovery_source)
    .bind(w.k8s_cluster_id)
    .bind(w.k8s_namespace.as_deref())
    .bind(w.workload_kind.as_deref())
    .bind(w.workload_name.as_deref())
    .bind(w.docker_host_id)
    .bind(w.podman_host_id)
    .bind(&member_keys_json)
    .bind(now)
    .bind(w.instance_count)
    .bind(w.latest_seen_at)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;

    if written == Some(id) {
        budget.created(project_id);
        // Its feed says what found it, as `DatabaseServerService` wrote it for one discovered,
        // and its project's label and owner rules are applied (`runCreatedSideEffects`).
        let record = id.to_string();
        write_discovered_line_in(pool, "DatabaseServer", &record).await;
        apply_rules_to_discovered_resource(
            pool,
            "DatabaseServer",
            &project_id.to_string(),
            &record,
        )
        .await;
    }
    Ok(u64::from(written.is_some()))
}

/// Real `DatabaseServer:DiscoverContainerDatabases` (`#14440` Finding 4):
/// inspects ONLY currently `'connected'` `KubernetesCluster`, `DockerHost`, and
/// `PodmanHost` inventory rows to discover database workloads by container image,
/// refresh `workloadLastSeenAt`/`lastSeenAt`/`instanceCount` from real sightings,
/// and zero `instanceCount` for workloads whose pods/containers disappeared (never
/// blindly stamping `NOW()` on stale rows!).
pub async fn discover_container_databases(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut touched = 0u64;
    let mut budget = DatabaseCreateBudget::from_env(deps);

    // ------------------------------------------------------------------
    // 1. Connected Kubernetes clusters
    // ------------------------------------------------------------------
    let clusters: Vec<(Uuid, Uuid, String, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "clusterIdentifier", "lastSeenAt"
           FROM "KubernetesCluster"
           WHERE "deletedAt" IS NULL
             AND "otelCollectorStatus" = $1
             AND "lastSeenAt" IS NOT NULL
           ORDER BY "_id" ASC
           LIMIT 2000"#,
    )
    .bind(STATUS_CONNECTED)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for (cluster_id, project_id, cluster_ident, cluster_last_seen) in clusters {
        if deadline.has_passed() {
            break;
        }
        let freshness_cutoff =
            cluster_last_seen - ChronoDuration::minutes(MEMBER_FRESHNESS_MINUTES);
        let pods = sqlx::query(
            r#"SELECT "name", "namespaceKey", "phase", "isReady",
                      "ownerReferences", "controllerDeploymentName", "spec", "lastSeenAt"
               FROM "KubernetesResource"
               WHERE "projectId" = $1
                 AND "kubernetesClusterId" = $2
                 AND "deletedAt" IS NULL
                 AND "kind" = 'Pod'
                 AND "lastSeenAt" >= $3
               LIMIT 5000"#,
        )
        .bind(project_id)
        .bind(cluster_id)
        .bind(freshness_cutoff)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        let mut workloads: HashMap<String, DiscoveredDbWorkload> = HashMap::new();
        let pid_str = project_id.to_string();

        for row in pods {
            let spec: Option<JsonValue> = row.try_get("spec").ok().flatten();
            let Some(db_system) = pod_database_system_from_spec(spec.as_ref()) else {
                continue;
            };
            let pod_name: String = row.try_get("name").unwrap_or_default();
            if pod_name.is_empty() {
                continue;
            }
            let ns: String = row
                .try_get::<Option<String>, _>("namespaceKey")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "default".to_string());
            let phase: Option<String> = row.try_get("phase").ok().flatten();
            let is_ready: Option<bool> = row.try_get("isReady").ok().flatten();
            let owner_refs: Option<JsonValue> = row.try_get("ownerReferences").ok().flatten();
            let ctrl_dep: Option<String> = row.try_get("controllerDeploymentName").ok().flatten();
            let pod_seen: DateTime<Utc> = row.try_get("lastSeenAt").unwrap_or(cluster_last_seen);

            let (wk_kind, wk_name) = normalize_workload_name_from_pod(
                &pod_name,
                owner_refs.as_ref(),
                ctrl_dep.as_deref(),
            );
            let wk_ident = format!(
                "k8s:{}:{}:{}:{}",
                cluster_id,
                ns.to_ascii_lowercase(),
                wk_kind.to_ascii_lowercase(),
                wk_name.to_ascii_lowercase()
            );

            let mut pod_attrs = BTreeMap::new();
            pod_attrs.insert("k8s.cluster.name".to_string(), cluster_ident.clone());
            pod_attrs.insert("k8s.namespace.name".to_string(), ns.clone());
            pod_attrs.insert("k8s.pod.name".to_string(), pod_name.clone());
            let pod_key = compute_entity_key(&pid_str, "k8s.pod", &pod_attrs);

            let running_inc = i32::from(pod_is_running(phase.as_deref(), is_ready));
            let entry = workloads
                .entry(wk_ident.clone())
                .or_insert_with(|| DiscoveredDbWorkload {
                    workload_identifier: wk_ident.clone(),
                    database_identifier: wk_ident,
                    display_name: format!("{wk_name} ({ns})"),
                    db_system,
                    discovery_source: "kubernetes",
                    k8s_cluster_id: Some(cluster_id),
                    k8s_namespace: Some(ns.clone()),
                    workload_kind: Some(wk_kind.to_string()),
                    workload_name: Some(wk_name.clone()),
                    docker_host_id: None,
                    podman_host_id: None,
                    instance_count: 0,
                    latest_seen_at: pod_seen,
                    member_keys: HashSet::new(),
                });
            entry.instance_count += running_inc;
            if pod_seen > entry.latest_seen_at {
                entry.latest_seen_at = pod_seen;
            }
            entry.member_keys.insert(pod_key);
        }

        let seen_wk_ids: Vec<String> = workloads.keys().cloned().collect();
        for w in workloads.values() {
            touched = touched.saturating_add(
                upsert_discovered_database_workload(&deps.pool, project_id, w, now, &mut budget)
                    .await?,
            );
        }

        // Zero `instanceCount` for previously discovered workloads on this connected cluster
        // that have no live pods left (scaled to 0 or deleted) without touching `lastSeenAt`!
        let _ = sqlx::query(
            r#"UPDATE "DatabaseServer"
               SET "instanceCount" = 0,
                   "updatedAt" = $4
               WHERE "projectId" = $1
                 AND "kubernetesClusterId" = $2
                 AND "deletedAt" IS NULL
                 AND "workloadIdentifier" IS NOT NULL
                 AND COALESCE("instanceCount", 0) > 0
                 AND NOT ("workloadIdentifier" = ANY($3::text[]))"#,
        )
        .bind(project_id)
        .bind(cluster_id)
        .bind(&seen_wk_ids)
        .bind(now)
        .execute(&deps.pool)
        .await;
    }

    // ------------------------------------------------------------------
    // 2. Connected Docker & Podman hosts
    // ------------------------------------------------------------------
    for (host_table, res_table, fk_col, prefix, source_slug) in [
        (
            "DockerHost",
            "DockerResource",
            "dockerHostId",
            "docker",
            "docker",
        ),
        (
            "PodmanHost",
            "PodmanResource",
            "podmanHostId",
            "podman",
            "podman",
        ),
    ] {
        if deadline.has_passed() {
            break;
        }
        let hosts_sql = format!(
            r#"SELECT "_id", "projectId", "lastSeenAt"
               FROM "{host_table}"
               WHERE "deletedAt" IS NULL
                 AND "otelCollectorStatus" = $1
                 AND "lastSeenAt" IS NOT NULL
               ORDER BY "_id" ASC
               LIMIT 2000"#
        );
        let hosts: Vec<(Uuid, Uuid, DateTime<Utc>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(hosts_sql.as_str()))
                .bind(STATUS_CONNECTED)
                .fetch_all(&deps.pool)
                .await
                .unwrap_or_default();

        for (host_id, project_id, host_last_seen) in hosts {
            if deadline.has_passed() {
                break;
            }
            let freshness_cutoff =
                host_last_seen - ChronoDuration::minutes(MEMBER_FRESHNESS_MINUTES);
            let res_sql = format!(
                r#"SELECT "name", "containerId", "imageName", "state", "lastSeenAt"
                   FROM "{res_table}"
                   WHERE "projectId" = $1
                     AND "{fk_col}" = $2
                     AND "deletedAt" IS NULL
                     AND "lastSeenAt" >= $3
                   LIMIT 2000"#
            );
            let containers = sqlx::query(sqlx::AssertSqlSafe(res_sql.as_str()))
                .bind(project_id)
                .bind(host_id)
                .bind(freshness_cutoff)
                .fetch_all(&deps.pool)
                .await
                .unwrap_or_default();

            let mut workloads: HashMap<String, DiscoveredDbWorkload> = HashMap::new();
            let pid_str = project_id.to_string();

            for row in containers {
                let image: String = row
                    .try_get::<Option<String>, _>("imageName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let Some(db_system) = classify_database_image(&image) else {
                    continue;
                };
                let cname: String = row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let clean_name = cname.trim().trim_start_matches('/').to_string();
                if clean_name.is_empty() {
                    continue;
                }
                let container_id: Option<String> = row.try_get("containerId").ok().flatten();
                let state: String = row
                    .try_get::<Option<String>, _>("state")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let c_seen: DateTime<Utc> = row.try_get("lastSeenAt").unwrap_or(host_last_seen);
                let is_running = state.is_empty() || state.eq_ignore_ascii_case("running");

                let wk_ident = format!("{prefix}:{host_id}:{}", clean_name.to_ascii_lowercase());
                let entry =
                    workloads
                        .entry(wk_ident.clone())
                        .or_insert_with(|| DiscoveredDbWorkload {
                            workload_identifier: wk_ident.clone(),
                            database_identifier: wk_ident,
                            display_name: clean_name.clone(),
                            db_system,
                            discovery_source: source_slug,
                            k8s_cluster_id: None,
                            k8s_namespace: None,
                            workload_kind: Some("Container".to_string()),
                            workload_name: Some(clean_name.clone()),
                            docker_host_id: (prefix == "docker").then_some(host_id),
                            podman_host_id: (prefix == "podman").then_some(host_id),
                            instance_count: 0,
                            latest_seen_at: c_seen,
                            member_keys: HashSet::new(),
                        });
                entry.instance_count += i32::from(is_running);
                if c_seen > entry.latest_seen_at {
                    entry.latest_seen_at = c_seen;
                }
                if let Some(cid) = container_id.filter(|s| !s.trim().is_empty()) {
                    let mut cattrs = BTreeMap::new();
                    cattrs.insert("container.id".to_string(), cid);
                    entry
                        .member_keys
                        .insert(compute_entity_key(&pid_str, "container", &cattrs));
                }
            }

            let seen_wk_ids: Vec<String> = workloads.keys().cloned().collect();
            for w in workloads.values() {
                touched = touched.saturating_add(
                    upsert_discovered_database_workload(
                        &deps.pool,
                        project_id,
                        w,
                        now,
                        &mut budget,
                    )
                    .await?,
                );
            }

            let zero_sql = format!(
                r#"UPDATE "DatabaseServer"
                   SET "instanceCount" = 0,
                       "updatedAt" = $4
                   WHERE "projectId" = $1
                     AND "{fk_col}" = $2
                     AND "deletedAt" IS NULL
                     AND "workloadIdentifier" IS NOT NULL
                     AND COALESCE("instanceCount", 0) > 0
                     AND NOT ("workloadIdentifier" = ANY($3::text[]))"#
            );
            let _ = sqlx::query(sqlx::AssertSqlSafe(zero_sql.as_str()))
                .bind(project_id)
                .bind(host_id)
                .bind(&seen_wk_ids)
                .bind(now)
                .execute(&deps.pool)
                .await;
        }
    }

    Ok(touched)
}

// ============================================================================
// 2. DatabaseServer:CleanupStaleResources
// ============================================================================

/// Marks quiet `DatabaseServer` collectors `'disconnected'` after
/// `DATABASE_SERVER_COLLECTOR_STALE_MINUTES` (default 15m) + 7m lag via
/// `ReceivingCoverage`, AND auto-archives non-manual `DatabaseServer` rows
/// unseen for `DATABASE_SERVER_AUTO_ARCHIVE_DAYS` (default 7d; respecting
/// 30-day `manuallyRestoredAt` grace).
pub async fn cleanup_stale_database_servers(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let collector_stale_mins = read_positive_env_i64(
        deps,
        "DATABASE_SERVER_COLLECTOR_STALE_MINUTES",
        DEFAULT_COLLECTOR_STALE_MINUTES,
    ) + DATABASE_COLLECTOR_LAG_MINUTES;
    let disconnect_cutoff =
        compute_receiving_silence_cutoff(&deps.pool, collector_stale_mins, now).await;

    let disconnected = sqlx::query(
        r#"UPDATE "DatabaseServer"
           SET "otelCollectorStatus" = $1,
               "updatedAt" = $3
           WHERE "deletedAt" IS NULL
             AND "otelCollectorStatus" = $2
             AND "collectorLastSeenAt" IS NOT NULL
             AND "collectorLastSeenAt" < $4"#,
    )
    .bind(STATUS_DISCONNECTED)
    .bind(STATUS_CONNECTED)
    .bind(now)
    .bind(disconnect_cutoff)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    let mut total = disconnected.rows_affected();

    // Auto-archive stale non-manual DatabaseServer rows.
    if let Some(archive_days) = read_auto_archive_days(
        deps,
        "DATABASE_SERVER_AUTO_ARCHIVE_DAYS",
        DEFAULT_AUTO_ARCHIVE_DAYS,
    ) {
        let archive_cutoff = now - ChronoDuration::days(archive_days);
        let restore_grace_cutoff = now - ChronoDuration::days(MANUAL_RESTORE_GRACE_DAYS);
        loop {
            if deadline.has_passed() {
                break;
            }
            let archived = sqlx::query(
                r#"UPDATE "DatabaseServer"
                   SET "isArchived" = TRUE,
                       "archivedAt" = $1,
                       "autoArchivedAt" = $1,
                       "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id"
                       FROM "DatabaseServer"
                       WHERE "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                         AND "discoverySource" IS NOT NULL
                         AND "discoverySource" <> 'manual'
                         AND COALESCE("otelCollectorStatus", '') <> $2
                         AND ("manuallyRestoredAt" IS NULL OR "manuallyRestoredAt" < $3)
                         AND (
                             "lastSeenAt" IS NOT NULL
                             OR "collectorLastSeenAt" IS NOT NULL
                             OR "workloadLastSeenAt" IS NOT NULL
                         )
                         AND GREATEST(
                             COALESCE("lastSeenAt", '1970-01-01T00:00:00Z'::timestamptz),
                             COALESCE("collectorLastSeenAt", '1970-01-01T00:00:00Z'::timestamptz),
                             COALESCE("workloadLastSeenAt", '1970-01-01T00:00:00Z'::timestamptz)
                         ) < $4
                       ORDER BY "_id" ASC
                       LIMIT $5
                   )"#,
            )
            .bind(now)
            .bind(STATUS_CONNECTED)
            .bind(restore_grace_cutoff)
            .bind(archive_cutoff)
            .bind(PAGE_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            let n = archived.rows_affected();
            total = total.saturating_add(n);
            if i64::try_from(n).unwrap_or(0) < PAGE_LIMIT {
                break;
            }
        }
    }

    Ok(total)
}

// ============================================================================
// 3. Cloud:CleanupStaleResources
// ============================================================================

/// Downtime-aware cleanup for `CloudResource` & `CloudResourceInstance`:
/// 1. Mark silent `'environment'` rows `'disconnected'` after 15 receiving minutes.
/// 2. Mark silent `'resource'` rows `'disconnected'` (clearing `healthSeverity`) after
///    `CLOUD_RESOURCE_DISCONNECTED_MINUTES` (default 60 receiving minutes).
/// 3. Restore previously auto-archived `'resource'` rows that have reported again.
/// 4. Auto-archive `'resource'` rows unseen for `CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS` (default 7d).
///    `autoArchivedAt` tells a row this job archived from one a person did: a person's archive
///    clears it (`ou_model_hooks::cloud_resource`), so the job never restores theirs; and a row
///    that still has it and is not archived is one a person restored while it was silent, which
///    is left alone until it reports again.
/// 5. Prune stale `CloudResourceInstance` rows for STILL `'connected'` environments only.
/// 6. In the first run of each hour, remove the apps of App Platforms that sent nothing for
///    `CLOUD_APP_RETENTION_DAYS` (default 30d), and the revisions no instance reported for as
///    long but the one an app runs now ([`prune_unseen_apps`]).
pub async fn cleanup_stale_cloud_resources(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut total = 0u64;

    // 1. Environments -> disconnected after 15 receiving minutes.
    let env_cutoff =
        compute_receiving_silence_cutoff(&deps.pool, DEFAULT_COLLECTOR_STALE_MINUTES, now).await;
    let r1 = sqlx::query(
        r#"UPDATE "CloudResource"
           SET "otelCollectorStatus" = $1,
               "updatedAt" = $3
           WHERE "deletedAt" IS NULL
             AND COALESCE("cloudResourceKind", 'environment') = 'environment'
             AND "otelCollectorStatus" = $2
             AND "lastSeenAt" IS NOT NULL
             AND "lastSeenAt" < $4"#,
    )
    .bind(STATUS_DISCONNECTED)
    .bind(STATUS_CONNECTED)
    .bind(now)
    .bind(env_cutoff)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    total = total.saturating_add(r1.rows_affected());

    // 2. Monitored resources -> disconnected + healthSeverity = NULL after 60 receiving minutes.
    let res_disconnect_mins = read_positive_env_i64(
        deps,
        "CLOUD_RESOURCE_DISCONNECTED_MINUTES",
        DEFAULT_CLOUD_RESOURCE_DISCONNECT_MINUTES,
    )
    .max(DEFAULT_COLLECTOR_STALE_MINUTES);
    let res_cutoff = compute_receiving_silence_cutoff(&deps.pool, res_disconnect_mins, now).await;
    let r2 = sqlx::query(
        r#"UPDATE "CloudResource"
           SET "otelCollectorStatus" = $1,
               "healthSeverity" = NULL,
               "updatedAt" = $3
           WHERE "deletedAt" IS NULL
             AND "cloudResourceKind" = 'resource'
             AND "otelCollectorStatus" = $2
             AND "lastSeenAt" IS NOT NULL
             AND "lastSeenAt" < $4"#,
    )
    .bind(STATUS_DISCONNECTED)
    .bind(STATUS_CONNECTED)
    .bind(now)
    .bind(res_cutoff)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    total = total.saturating_add(r2.rows_affected());

    // 3. Auto-restore previously auto-archived `'resource'` rows that started reporting again.
    let restored = sqlx::query(
        r#"UPDATE "CloudResource"
           SET "isArchived" = FALSE,
               "archivedAt" = NULL,
               "archivedByUserId" = NULL,
               "autoArchivedAt" = NULL,
               "otelCollectorStatus" = $1,
               "updatedAt" = $2
           WHERE "deletedAt" IS NULL
             AND "cloudResourceKind" = 'resource'
             AND COALESCE("isArchived", FALSE) = TRUE
             AND "autoArchivedAt" IS NOT NULL
             AND "lastSeenAt" IS NOT NULL
             AND "lastSeenAt" > "autoArchivedAt""#,
    )
    .bind(STATUS_CONNECTED)
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    total = total.saturating_add(restored.rows_affected());
    // One a person restored while it was silent reports again: the sweep may archive it again
    // should it ever go silent.
    sqlx::query(
        r#"UPDATE "CloudResource"
           SET "autoArchivedAt" = NULL
           WHERE "deletedAt" IS NULL
             AND "cloudResourceKind" = 'resource'
             AND COALESCE("isArchived", FALSE) = FALSE
             AND "autoArchivedAt" IS NOT NULL
             AND "lastSeenAt" > "autoArchivedAt""#,
    )
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    // 4. Auto-archive silent `'resource'` rows after CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS (default 7d).
    if let Some(archive_days) = read_auto_archive_days(
        deps,
        "CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS",
        DEFAULT_AUTO_ARCHIVE_DAYS,
    ) {
        let archive_cutoff = now - ChronoDuration::days(archive_days);
        loop {
            if deadline.has_passed() {
                break;
            }
            let archived = sqlx::query(
                r#"UPDATE "CloudResource"
                   SET "isArchived" = TRUE,
                       "archivedAt" = $1,
                       "autoArchivedAt" = $1,
                       "archivedByUserId" = NULL,
                       "otelCollectorStatus" = $2,
                       "healthSeverity" = NULL,
                       "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id"
                       FROM "CloudResource"
                       WHERE "deletedAt" IS NULL
                         AND "cloudResourceKind" = 'resource'
                         AND COALESCE("isArchived", FALSE) = FALSE
                         AND "autoArchivedAt" IS NULL
                         AND COALESCE("lastSeenAt", "createdAt") < $3
                       ORDER BY COALESCE("lastSeenAt", "createdAt") ASC
                       LIMIT $4
                   )"#,
            )
            .bind(now)
            .bind(STATUS_DISCONNECTED)
            .bind(archive_cutoff)
            .bind(PAGE_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            let n = archived.rows_affected();
            total = total.saturating_add(n);
            if i64::try_from(n).unwrap_or(0) < PAGE_LIMIT {
                break;
            }
        }
    }

    // 5. Prune stale CloudResourceInstance rows for STILL `'connected'` environments only.
    let stale_minutes = read_positive_env_i64(deps, "CLOUD_INSTANCE_STALE_MINUTES", 10);
    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let envs: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "_id", "lastSeenAt"
               FROM "CloudResource"
               WHERE "deletedAt" IS NULL
                 AND COALESCE("cloudResourceKind", 'environment') = 'environment'
                 AND "otelCollectorStatus" = $1
                 AND "lastSeenAt" IS NOT NULL
                 AND ($2::uuid IS NULL OR "_id" > $2)
               ORDER BY "_id" ASC
               LIMIT $3"#,
        )
        .bind(STATUS_CONNECTED)
        .bind(after_id)
        .bind(PAGE_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        if envs.is_empty() {
            break;
        }
        let page_len = envs.len();
        after_id = envs.last().map(|(id, _)| *id);
        let parent_ids: Vec<Uuid> = envs.iter().map(|(id, _)| *id).collect();
        let cutoffs: Vec<DateTime<Utc>> = envs
            .iter()
            .map(|(_, ls)| *ls - ChronoDuration::minutes(stale_minutes))
            .collect();
        let del = sqlx::query(
            r#"DELETE FROM "CloudResourceInstance" AS c
               USING UNNEST($1::uuid[], $2::timestamptz[]) AS p(parent_id, cutoff)
               WHERE c."cloudResourceId" = p.parent_id
                 AND c."lastSeenAt" < p.cutoff"#,
        )
        .bind(&parent_ids)
        .bind(&cutoffs)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        total = total.saturating_add(del.rows_affected());
        if i64::try_from(page_len).unwrap_or(0) < PAGE_LIMIT {
            break;
        }
    }

    // 6. Apps and revisions, once an hour.
    if now.minute() < APP_PRUNE_MINUTES {
        total = total.saturating_add(prune_unseen_apps(deps, deadline).await?);
    }

    Ok(total)
}

/// Removes the App Platforms apps that sent nothing for the retention days, with their
/// revisions, and the revisions no instance reported for as long but the one each app runs now
/// (`pruneUnseenAppsAndRevisions`): a service deleted on its platform just stops sending, and
/// nothing else says it is gone. Measured from each environment's own last telemetry, so one
/// whose telemetry stopped altogether keeps its apps and their history until it reports again.
/// Returns how many went.
pub async fn prune_unseen_apps(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    let retention_days =
        read_positive_env_i64(deps, "CLOUD_APP_RETENTION_DAYS", DEFAULT_APP_RETENTION_DAYS);
    let mut total = 0u64;
    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let environments: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "_id", "lastSeenAt"
               FROM "CloudResource"
               WHERE "deletedAt" IS NULL
                 AND COALESCE("cloudResourceKind", 'environment') = 'environment'
                 AND "lastSeenAt" IS NOT NULL
                 AND ($1::uuid IS NULL OR "_id" > $1)
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(PAGE_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        let Some((last_id, _)) = environments.last() else {
            break;
        };
        after_id = Some(*last_id);
        let ids: Vec<Uuid> = environments.iter().map(|(id, _)| *id).collect();
        let cutoffs: Vec<DateTime<Utc>> = environments
            .iter()
            .map(|(_, last_seen)| *last_seen - ChronoDuration::days(retention_days))
            .collect();
        for sql in [
            r#"DELETE FROM "CloudApp" AS app
               USING UNNEST($1::uuid[], $2::timestamptz[]) AS environment(id, cutoff)
               WHERE app."cloudResourceId" = environment.id
                 AND app."lastSeenAt" < environment.cutoff"#,
            r#"DELETE FROM "CloudAppRevision" AS gone
               USING UNNEST($1::uuid[], $2::timestamptz[]) AS environment(id, cutoff), "CloudApp" AS app
               WHERE app."cloudResourceId" = environment.id
                 AND gone."cloudAppId" = app."_id"
                 AND gone."lastSeenAt" < environment.cutoff
                 AND gone."revision" IS DISTINCT FROM app."currentRevision""#,
        ] {
            let removed = sqlx::query(sql)
                .bind(&ids)
                .bind(&cutoffs)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            total = total.saturating_add(removed.rows_affected());
        }
        if i64::try_from(environments.len()).unwrap_or(0) < PAGE_LIMIT {
            break;
        }
    }
    Ok(total)
}

// ============================================================================
// 4. MessageQueue:CleanupStaleResources
// ============================================================================

/// Auto-archives non-manual `MessageQueue` rows (`discoverySource IS NOT NULL AND
/// discoverySource <> 'manual'`, matching real values `'traces'` and `'broker-metrics'`)
/// unseen for `MESSAGE_QUEUE_AUTO_ARCHIVE_DAYS` (default 7d; respecting 30-day
/// `manuallyRestoredAt` grace), without a 500-row cap.
pub async fn cleanup_stale_message_queues(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(archive_days) = read_auto_archive_days(
        deps,
        "MESSAGE_QUEUE_AUTO_ARCHIVE_DAYS",
        DEFAULT_AUTO_ARCHIVE_DAYS,
    ) else {
        return Ok(0);
    };
    let now = Utc::now();
    let cutoff = now - ChronoDuration::days(archive_days);
    let restore_grace_cutoff = now - ChronoDuration::days(MANUAL_RESTORE_GRACE_DAYS);
    let mut total = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let res = sqlx::query(
            r#"UPDATE "MessageQueue"
               SET "isArchived" = TRUE,
                   "archivedAt" = $1,
                   "autoArchivedAt" = $1,
                   "updatedAt" = $1
               WHERE "_id" IN (
                   SELECT "_id"
                   FROM "MessageQueue"
                   WHERE "deletedAt" IS NULL
                     AND COALESCE("isArchived", FALSE) = FALSE
                     AND "discoverySource" IS NOT NULL
                     AND "discoverySource" <> 'manual'
                     AND ("manuallyRestoredAt" IS NULL OR "manuallyRestoredAt" < $2)
                     AND "lastSeenAt" IS NOT NULL
                     AND "lastSeenAt" < $3
                   ORDER BY "_id" ASC
                   LIMIT $4
               )"#,
        )
        .bind(now)
        .bind(restore_grace_cutoff)
        .bind(cutoff)
        .bind(PAGE_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        let n = res.rows_affected();
        total = total.saturating_add(n);
        if i64::try_from(n).unwrap_or(0) < PAGE_LIMIT {
            break;
        }
    }

    Ok(total)
}

// ============================================================================
// 5. Rum:CleanupStaleResources
// ============================================================================

/// Flips quiet `RumApplication` rows from `'connected'` to `'disconnected'` after 15
/// receiving minutes (`ReceivingCoverage`) WITHOUT modifying `updatedAt` (matching
/// `RumApplicationService.ts:791-830`).
pub async fn cleanup_stale_rum_applications(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff =
        compute_receiving_silence_cutoff(&deps.pool, DEFAULT_COLLECTOR_STALE_MINUTES, Utc::now())
            .await;
    let res = sqlx::query(
        r#"UPDATE "RumApplication"
           SET "otelCollectorStatus" = $1
           WHERE "deletedAt" IS NULL
             AND "otelCollectorStatus" = $2
             AND "lastSeenAt" IS NOT NULL
             AND "lastSeenAt" < $3"#,
    )
    .bind(STATUS_DISCONNECTED)
    .bind(STATUS_CONNECTED)
    .bind(cutoff)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}
