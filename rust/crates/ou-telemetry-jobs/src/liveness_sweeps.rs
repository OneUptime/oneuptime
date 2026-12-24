//! Downtime-aware liveness, auto-archive and stale-resource sweeps (`#14440` Finding 4):
//! - `Cloud:CleanupStaleResources`
//! - `Rum:CleanupStaleResources`
//!
//! `DatabaseServer:CleanupStaleResources` and `MessageQueue:CleanupStaleResources` run here too,
//! from [`crate::database_cleanup`], and `DatabaseServer:DiscoverContainerDatabases` from
//! [`crate::container_databases`].
//!
//! Uses ONE canonical set of lowercase collector statuses (`STATUS_CONNECTED`,
//! `STATUS_DISCONNECTED`), `ReceivingCoverage` gap math over `"InstanceReceivingPeriod"`
//! & `"InstanceIngestLossPeriod"`, and respects Node's exact auto-archive env vars
//! and 30-day `manuallyRestoredAt` grace windows.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Timelike as _, Utc};
use ou_model_hooks::resource_feeds::cleaned_up::{
    write_archived_lines, write_restored_lines, WhyArchived,
};
use ou_model_hooks::DashboardUrl;
use ou_telemetry::discovery::cloud_app_resource::{
    link_platform_resources_safely, project_ids_with_platform_resource_apps,
};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::domain_sweeps::read_stale_minutes;
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::types::Uuid;
use sqlx::PgPool;
use std::sync::Arc;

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
const DEFAULT_CLOUD_RESOURCE_DISCONNECT_MINUTES: i64 = 60;
const DEFAULT_AUTO_ARCHIVE_DAYS: i64 = 7;
/// The least `CLOUD_INSTANCE_STALE_MINUTES` that counts (`getStaleThresholdMinutes`): that an
/// instance was seen is written once in five minutes, so the row of one that runs can be older
/// than that.
const LEAST_INSTANCE_STALE_MINUTES: i64 = 10;
/// How many days an app of App Platforms that sends nothing stays listed
/// (`DEFAULT_CLOUD_APP_RETENTION_DAYS`): a job that runs once a month keeps its row.
const DEFAULT_APP_RETENTION_DAYS: i64 = 30;
/// The minutes of an hour in whose run the apps are pruned (`isAppPruneTick`): the job runs
/// every five.
const APP_PRUNE_MINUTES: u32 = 5;
const PAGE_LIMIT: i64 = 500;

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
                crate::container_databases::discover_container_databases(
                    &self.deps,
                    &ctx.deadline,
                    &ctx.report,
                )
                .await
            }
            DATABASE_SERVER_CLEANUP_JOB => {
                crate::database_cleanup::cleanup_stale_database_servers(&self.deps).await?
            }
            CLOUD_CLEANUP_JOB => cleanup_stale_cloud_resources(&self.deps, &ctx.deadline).await?,
            MESSAGE_QUEUE_CLEANUP_JOB => {
                crate::database_cleanup::cleanup_stale_message_queues(&self.deps).await?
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

// 1. DatabaseServer:DiscoverContainerDatabases: `crate::container_databases`.

// 2. DatabaseServer:CleanupStaleResources: `crate::database_cleanup`.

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
///    clears it (`ou_model_hooks`), so the job never restores theirs; and a row
///    that still has it and is not archived is one a person restored while it was silent, which
///    is left alone until it reports again.
/// 5. Prune stale `CloudResourceInstance` rows for STILL `'connected'` environments only.
/// 6. In the first run of each hour, remove the apps of App Platforms that sent nothing for
///    `CLOUD_APP_RETENTION_DAYS` (default 30d), and the revisions no instance reported for as
///    long but the one an app runs now ([`prune_unseen_apps`]); then tie every app of a
///    platform a cloud lists again to the resource it runs as
///    ([`link_apps_to_their_cloud_resources`]).
///
/// A step that fails is logged and the steps after it still run; the run then fails (#12930).
pub async fn cleanup_stale_cloud_resources(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    // A step that fails ends the run as failed once every step ran (#12930).
    let mut steps = Steps::default();

    // 1. Environments -> disconnected after 15 receiving minutes.
    let environments = async {
        let env_cutoff =
            compute_receiving_silence_cutoff(&deps.pool, DEFAULT_COLLECTOR_STALE_MINUTES, now)
                .await;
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
        Ok::<u64, HandlerError>(r1.rows_affected())
    }
    .await;
    steps.add("markDisconnectedResources", environments);

    // 2. Monitored resources -> disconnected + healthSeverity = NULL after 60 receiving minutes.
    let resources = async {
        let res_disconnect_mins = read_positive_env_i64(
            deps,
            "CLOUD_RESOURCE_DISCONNECTED_MINUTES",
            DEFAULT_CLOUD_RESOURCE_DISCONNECT_MINUTES,
        )
        .max(DEFAULT_COLLECTOR_STALE_MINUTES);
        let res_cutoff =
            compute_receiving_silence_cutoff(&deps.pool, res_disconnect_mins, now).await;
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
        Ok::<u64, HandlerError>(r2.rows_affected())
    }
    .await;
    steps.add("markUnreportedMonitoredResources", resources);

    // 3. Auto-restore previously auto-archived `'resource'` rows that started reporting again.
    let archive = async {
        let dashboard_url = DashboardUrl::from_env(&deps.env);
        let mut count = 0u64;
        let restored: Vec<(Uuid, Uuid)> = sqlx::query_as(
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
             AND "lastSeenAt" > "autoArchivedAt"
           RETURNING "projectId", "_id""#,
        )
        .bind(STATUS_CONNECTED)
        .bind(now)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        write_restored_lines(&deps.service, &dashboard_url, &restored).await;
        count = count.saturating_add(restored.len() as u64);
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
                let archived: Vec<(Uuid, Uuid)> = sqlx::query_as(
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
                   )
                   RETURNING "projectId", "_id""#,
                )
                .bind(now)
                .bind(STATUS_DISCONNECTED)
                .bind(archive_cutoff)
                .bind(PAGE_LIMIT)
                .fetch_all(&deps.pool)
                .await
                .map_err(failed)?;
                let why = WhyArchived::NotSeenForDays(archive_days);
                write_archived_lines(&deps.service, &dashboard_url, &archived, why).await;
                count = count.saturating_add(archived.len() as u64);
                if i64::try_from(archived.len()).unwrap_or(0) < PAGE_LIMIT {
                    break;
                }
            }
        }
        Ok::<u64, HandlerError>(count)
    }
    .await;
    steps.add("cloud resource auto-archive", archive);

    // 5. Prune stale CloudResourceInstance rows for STILL `'connected'` environments only.
    let instances = async {
        let mut count = 0u64;
        let stale_minutes = read_stale_minutes(
            deps,
            "CLOUD_INSTANCE_STALE_MINUTES",
            LEAST_INSTANCE_STALE_MINUTES,
        );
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
            count = count.saturating_add(del.rows_affected());
            if i64::try_from(page_len).unwrap_or(0) < PAGE_LIMIT {
                break;
            }
        }
        Ok::<u64, HandlerError>(count)
    }
    .await;
    steps.add("instance prune", instances);

    // 6. Apps and revisions once an hour, each app then tied again to the resource it runs as.
    if now.minute() < APP_PRUNE_MINUTES {
        steps.add("app prune", prune_unseen_apps(deps, deadline).await);
        steps.add(
            "tying apps to the cloud resources they run as",
            link_apps_to_their_cloud_resources(deps, deadline).await,
        );
    }

    steps.finish()
}

/// What the sweep's steps did, and the first that failed (`CronRunReport.failed`).
#[derive(Debug, Default)]
struct Steps {
    total: u64,
    failure: Option<HandlerError>,
}

impl Steps {
    /// One step's outcome: a failure is logged, and the steps after it still run.
    fn add(&mut self, step: &str, outcome: Result<u64, HandlerError>) {
        match outcome {
            Ok(count) => self.total = self.total.saturating_add(count),
            Err(error) => {
                tracing::error!("{CLOUD_CLEANUP_JOB}: {step} failed: {error}");
                self.failure.get_or_insert(error);
            }
        }
    }

    /// The run: failed when a step failed, else what the steps did.
    fn finish(self) -> Result<u64, HandlerError> {
        self.failure.map_or(Ok(self.total), Err)
    }
}

/// Every project's apps of a platform whose apps run as a cloud resource (an App Service site
/// or slot, a Container App, a Cloud Run or App Engine service, an ECS or App Runner service),
/// tied again to the resource each runs as (`linkAppsToTheirCloudResources`, #10407): the
/// sweep archives a resource that went silent and restores one that reports again, a collector
/// finds resources no connection reads, and a person deletes one - each changes which resource
/// an app keeps. A connection's read links its project's apps as it ends; this catches the
/// rest. A project that fails is logged by the link itself, and the others go on. How many
/// apps were tied to another resource, or to none.
pub async fn link_apps_to_their_cloud_resources(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    let projects = project_ids_with_platform_resource_apps(&deps.pool)
        .await
        .map_err(failed)?;
    let mut changed = 0u64;
    for project_id in projects {
        if deadline.has_passed() {
            break;
        }
        let linked = link_platform_resources_safely(&deps.pool, project_id, None).await;
        changed = changed.saturating_add(u64::try_from(linked).unwrap_or(u64::MAX));
    }
    if changed > 0 {
        tracing::debug!(
            "{CLOUD_CLEANUP_JOB}: tied {changed} app(s) to another cloud resource, or to none"
        );
    }
    Ok(changed)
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

// 4. MessageQueue:CleanupStaleResources: `crate::database_cleanup`.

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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::EnvSource;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_workers::execution::{DeadlineReason, JobDeadline};

    fn test_deps(pool: &PgPool, pairs: Vec<(&str, &str)>) -> ExecutorDeps {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        ExecutorDeps::new(
            pool.clone(),
            Arc::new(service),
            Arc::new(ou_cache::LocalCacheBackend::new(128)),
        )
        .with_env(EnvSource::from_pairs(pairs))
    }

    #[tokio::test]
    async fn receiving_silence_cutoff_env_helpers_and_cloud_instance_prune_cover_gap_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let now = Utc::now();

        // Seed adjacent receiving periods (merged), an inter-period gap, an open tail gap,
        // and an overlapping ingest-loss period.
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        for (start_min_ago, end_min_ago) in [(180, 120), (118, 90), (60, 40), (30, 10)] {
            sqlx::query(
                r#"INSERT INTO "InstanceReceivingPeriod"
                   ("_id", "startedAt", "lastReceivingAt", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 1, NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(now - ChronoDuration::minutes(start_min_ago))
            .bind(now - ChronoDuration::minutes(end_min_ago))
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "InstanceIngestLossPeriod"
               ("_id", "startedAt", "lastLostAt", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(now - ChronoDuration::minutes(45))
        .bind(now - ChronoDuration::minutes(25))
        .execute(&mut *tx)
        .await?;

        // Connected environment with one stale and one fresh CloudResourceInstance.
        let project_id = Uuid::new_v4();
        let env_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudResource"
               ("_id", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind", "otelCollectorStatus", "lastSeenAt", "isArchived", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'prod-env', $3, 'env-1', 'environment', 'connected', $4, FALSE, 1, NOW(), NOW())"#,
        )
        .bind(env_id)
        .bind(project_id)
        .bind(format!("env-{}", env_id.simple()))
        .bind(now)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResourceInstance"
               ("_id", "projectId", "cloudResourceId", "instanceName", "lastSeenAt", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'stale-inst', $4, 1, NOW(), NOW()),
                      ($5, $2, $3, 'fresh-inst', $6, 1, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(env_id)
        .bind(now - ChronoDuration::minutes(30))
        .bind(Uuid::new_v4())
        .bind(now - ChronoDuration::minutes(2))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        // Cutoff with gaps extends further back than 15 wall-clock minutes.
        let cutoff_15 = compute_receiving_silence_cutoff(&pool, 15, now).await;
        assert!(cutoff_15 < now - ChronoDuration::minutes(15));
        // Short required window satisfied before the most recent gap ends.
        let cutoff_1 = compute_receiving_silence_cutoff(&pool, 1, now).await;
        assert!(cutoff_1 <= now);

        // Env parsing helpers: positive, 0 (disables auto-archive), invalid fallback.
        let deps_zero = test_deps(
            &pool,
            vec![
                ("CLOUD_APP_RETENTION_DAYS", "10"),
                ("CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS", "0"),
            ],
        );
        assert_eq!(
            read_positive_env_i64(&deps_zero, "CLOUD_APP_RETENTION_DAYS", 5),
            10
        );
        assert_eq!(
            read_auto_archive_days(&deps_zero, "CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS", 7),
            None
        );
        let deps_pos = test_deps(
            &pool,
            vec![
                ("CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS", "14"),
                ("BAD_ARCHIVE", "nope"),
            ],
        );
        assert_eq!(
            read_auto_archive_days(&deps_pos, "CLOUD_RESOURCE_AUTO_ARCHIVE_DAYS", 7),
            Some(14)
        );
        assert_eq!(read_auto_archive_days(&deps_pos, "BAD_ARCHIVE", 7), Some(7));

        // Steps error aggregation.
        let mut steps = Steps::default();
        steps.add("ok", Ok(2));
        steps.add("err", Err(HandlerError::Failed("boom".to_string())));
        assert!(steps.finish().is_err());

        // Passed deadline short-circuits cloud & RUM cleanups.
        let passed = JobDeadline::none();
        passed.end(DeadlineReason::Shutdown("test".to_string()));
        assert_eq!(cleanup_stale_cloud_resources(&deps_zero, &passed).await?, 0);
        assert_eq!(
            cleanup_stale_rum_applications(&deps_zero, &passed).await?,
            0
        );

        // Real cleanup prunes stale instance and preserves fresh instance.
        let pruned = cleanup_stale_cloud_resources(&deps_zero, &JobDeadline::none()).await?;
        assert!(pruned >= 1);
        let remaining: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "CloudResourceInstance" WHERE "cloudResourceId" = $1"#,
        )
        .bind(env_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(remaining, 1);

        let _ = prune_unseen_apps(&deps_zero, &JobDeadline::none()).await?;
        let _ = link_apps_to_their_cloud_resources(&deps_zero, &JobDeadline::none()).await?;
        Ok(())
    }

    /// An instance stays listed for 15 minutes after it was seen, counted from the last telemetry
    /// of its environment, or for as long as `CLOUD_INSTANCE_STALE_MINUTES` says; a value below
    /// ten, or one that is no number, counts as 15 (#18673).
    #[tokio::test]
    async fn an_instance_stays_for_the_minutes_the_setting_says(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let env_id = Uuid::new_v4();
        let last_telemetry = Utc::now() - ChronoDuration::minutes(3);
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
        )
        .bind(project_id)
        .bind(format!("shop-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResource"
               ("_id", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
                "otelCollectorStatus", "lastSeenAt", "isArchived", "version")
               VALUES ($1, $2, 'prod-env', $3, 'env-1', 'environment', 'connected', $4, FALSE, 1)"#,
        )
        .bind(env_id)
        .bind(project_id)
        .bind(format!("env-{}", env_id.simple()))
        .bind(last_telemetry)
        .execute(&pool)
        .await?;

        for (setting, stays) in [
            (None, vec!["quiet-12"]),
            (Some("5"), vec!["quiet-12"]),
            (Some("soon"), vec!["quiet-12"]),
            (Some("45"), vec!["quiet-12", "quiet-16", "quiet-40"]),
        ] {
            sqlx::query(r#"DELETE FROM "CloudResourceInstance" WHERE "projectId" = $1"#)
                .bind(project_id)
                .execute(&pool)
                .await?;
            for quiet_minutes in [12, 16, 40, 50] {
                sqlx::query(
                    r#"INSERT INTO "CloudResourceInstance"
                       ("projectId", "cloudResourceId", "instanceName", "lastSeenAt", "version")
                       VALUES ($1, $2, $3, $4, 1)"#,
                )
                .bind(project_id)
                .bind(env_id)
                .bind(format!("quiet-{quiet_minutes}"))
                .bind(last_telemetry - ChronoDuration::minutes(quiet_minutes))
                .execute(&pool)
                .await?;
            }
            let pairs = setting.map(|value| ("CLOUD_INSTANCE_STALE_MINUTES", value));
            let deps = test_deps(&pool, pairs.into_iter().collect());
            cleanup_stale_cloud_resources(&deps, &JobDeadline::none()).await?;
            let left: Vec<String> = sqlx::query_scalar(
                r#"SELECT "instanceName" FROM "CloudResourceInstance"
                   WHERE "projectId" = $1 ORDER BY "instanceName""#,
            )
            .bind(project_id)
            .fetch_all(&pool)
            .await?;
            assert_eq!(left, stays, "with {setting:?}");
        }
        Ok(())
    }
}
