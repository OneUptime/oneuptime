//! `Monitor:KeepCurrentStateConsistent` (Node's job and `MonitorStatusTimelineReconciler`).
//!
//! Two probe results for the same monitor can resolve the same predecessor and both insert
//! a status row milliseconds apart; only the later one is ever closed. An orphaned open row
//! poisons what reads the timeline: a status page's uptime treats it as running until the
//! next event, months of phantom downtime. And with several open rows there is no telling
//! which one is the monitor's current status. So, daily and at start-up:
//!
//! 1. Every open row (`endsAt IS NULL`) that has a strictly later row on its monitor is
//!    closed at that later row's start ([`repair_stale_open_rows`]), oldest first, a batch
//!    per monitor at a time, ordered by `startsAt`, never `createdAt`.
//! 2. Each monitor repaired, and only those, has its current status refreshed from its one
//!    open row ([`refresh_monitor_current_status`]): a monitor that still has several open
//!    rows, or that failed, is left alone rather than given an orphan's status.
//! 3. Every monitor with no status timeline left has its current status recorded again as
//!    one open row ([`restore_missing_status_timelines`]): from its last status change in
//!    its feed, or else from when it was created; never one created in the last hour, which
//!    may still be writing its first row.
//! 4. Every monitor whose create came to no end has the rest of it done by the follow-up job of
//!    a new record.
//!
//! A failure in one step does not keep the other from running, and the run ends failed.

use crate::catalog::JobExecutionResult;
use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::{root, table, ExecutorDeps};
use crate::executors::unfinished_monitors::go_on_with_unfinished_monitors;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_model_hooks::network_device_status::follow_monitor_status;
use serde_json::{json, Map};
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

/// Stale open rows repaired per monitor per statement (`DEFAULT_STALE_OPEN_ROW_BATCH_SIZE`).
pub const STALE_OPEN_ROW_BATCH_SIZE: i64 = 1000;
/// Monitors restored per statement (`DEFAULT_RESTORE_BATCH_SIZE`).
pub const RESTORE_BATCH_SIZE: i64 = 1000;
/// A monitor this new may still be writing its first status row
/// (`RESTORE_GRACE_PERIOD_IN_MINUTES`).
pub const RESTORE_GRACE_PERIOD_IN_MINUTES: i64 = 60;
/// A runaway guard: every round that is not the last repairs a whole batch (`MAX_ROUNDS`).
const MAX_ROUNDS: usize = 100_000;
/// How many restored monitors the log names by id; the rest are counted.
const MONITORS_NAMED_IN_LOG: usize = 100;
/// `MonitorFeedEventType.MonitorStatusChanged`.
const MONITOR_STATUS_CHANGED: &str = "MonitorStatusChanged";
const JOB: &str = "Monitor:KeepCurrentStateConsistent";

/// What the restored row's View Cause says, naming the product the installation goes by
/// (`getRestoredStatusEventRootCause`).
pub fn restored_status_event_root_cause(product_name: &str) -> String {
    format!(
        "Restored by {product_name}. This monitor's status history had been deleted, so its current status was recorded again, starting at its last recorded status change (or when the monitor was created)."
    )
}

/// What a repair run did (`RepairStaleOpenRowsResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepairStaleOpenRowsResult {
    /// Open rows examined.
    pub scanned: u64,
    /// Open rows closed.
    pub repaired: u64,
    /// Monitors that had a stale open row when the run began.
    pub monitors_with_stale_rows: u64,
    /// Monitors with at least one row closed.
    pub repaired_monitor_ids: Vec<Uuid>,
    /// Monitors whose repair failed: skipped for the rest of the run.
    pub failed_monitor_ids: Vec<Uuid>,
}

/// The monitors that have at least one stale open row: an open row with a strictly later
/// row on the same monitor (`getMonitorIdsWithStaleOpenRows`).
async fn monitor_ids_with_stale_open_rows(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT DISTINCT t."monitorId" AS "monitorId"
           FROM "MonitorStatusTimeline" t
           WHERE t."endsAt" IS NULL
             AND t."deletedAt" IS NULL
             AND t."startsAt" IS NOT NULL
             AND EXISTS (
               SELECT 1
               FROM "MonitorStatusTimeline" n
               WHERE n."monitorId" = t."monitorId"
                 AND n."deletedAt" IS NULL
                 AND n."startsAt" > t."startsAt"
             )
           ORDER BY t."monitorId" ASC"#,
    )
    .fetch_all(pool)
    .await
}

/// Closes up to `batch_size` stale open rows of one monitor, oldest first, each at the start
/// of the next row (`repairStaleOpenRowsBatch`): the rows examined and the rows closed. The
/// update checks again that the row is still open, so a writer that closed it meanwhile
/// keeps the end it wrote.
async fn repair_stale_open_rows_batch(
    pool: &PgPool,
    monitor_id: Uuid,
    batch_size: i64,
) -> Result<(u64, u64), sqlx::Error> {
    let (scanned, repaired): (i32, i32) = sqlx::query_as(
        r#"WITH candidates AS (
             SELECT
               t."_id" AS "_id",
               (
                 SELECT MIN(n."startsAt")
                 FROM "MonitorStatusTimeline" n
                 WHERE n."monitorId" = t."monitorId"
                   AND n."deletedAt" IS NULL
                   AND n."startsAt" > t."startsAt"
               ) AS "nextStartsAt"
             FROM "MonitorStatusTimeline" t
             WHERE t."monitorId" = $1::uuid
               AND t."endsAt" IS NULL
               AND t."deletedAt" IS NULL
               AND t."startsAt" IS NOT NULL
             ORDER BY t."startsAt" ASC
             LIMIT $2
           ),
           repaired AS (
             UPDATE "MonitorStatusTimeline" m
             SET "endsAt" = c."nextStartsAt",
                 "updatedAt" = NOW(),
                 "version" = m."version" + 1
             FROM candidates c
             WHERE m."_id" = c."_id"
               AND m."endsAt" IS NULL
               AND c."nextStartsAt" IS NOT NULL
             RETURNING m."_id"
           )
           SELECT
             (SELECT COUNT(*) FROM candidates)::int AS "scanned",
             (SELECT COUNT(*) FROM repaired)::int AS "repaired""#,
    )
    .bind(monitor_id)
    .bind(batch_size.max(1))
    .fetch_one(pool)
    .await?;
    Ok((
        u64::try_from(scanned).unwrap_or(0),
        u64::try_from(repaired).unwrap_or(0),
    ))
}

/// Closes every stale open row (`repairStaleOpenRows`): each monitor's rows a batch at a
/// time, round after round, until a monitor's batch comes back short. A monitor whose
/// repair fails is skipped for the rest of the run.
pub async fn repair_stale_open_rows(
    pool: &PgPool,
    batch_size: i64,
) -> Result<RepairStaleOpenRowsResult, sqlx::Error> {
    let batch_size = batch_size.clamp(1, 10_000);
    let monitor_ids = monitor_ids_with_stale_open_rows(pool).await?;
    let mut result = RepairStaleOpenRowsResult {
        monitors_with_stale_rows: monitor_ids.len() as u64,
        ..RepairStaleOpenRowsResult::default()
    };
    let mut repaired = BTreeSet::new();
    let mut failed_ids = BTreeSet::new();
    let mut pending = monitor_ids;
    let mut round = 0;
    while !pending.is_empty() {
        round += 1;
        if round > MAX_ROUNDS {
            tracing::error!(
                "MonitorStatusTimelineReconciler: aborting after {MAX_ROUNDS} rounds with {} monitor(s) still pending. This should be unreachable.",
                pending.len()
            );
            break;
        }
        let mut still_pending = Vec::new();
        for monitor_id in pending {
            match repair_stale_open_rows_batch(pool, monitor_id, batch_size).await {
                Ok((scanned, closed)) => {
                    result.scanned += scanned;
                    result.repaired += closed;
                    if closed > 0 {
                        repaired.insert(monitor_id);
                    }
                    // A whole batch closed: there may be more on this monitor.
                    if closed >= u64::try_from(batch_size).unwrap_or(u64::MAX) {
                        still_pending.push(monitor_id);
                    }
                }
                Err(error) => {
                    tracing::error!(
                        error = %error,
                        "MonitorStatusTimelineReconciler: failed to repair stale open rows for monitor {monitor_id}."
                    );
                    failed_ids.insert(monitor_id);
                }
            }
        }
        pending = still_pending;
    }
    result.repaired_monitor_ids = repaired.into_iter().collect();
    result.failed_monitor_ids = failed_ids.into_iter().collect();
    Ok(result)
}

/// Sets a monitor's current status from its one open status row
/// (`MonitorService.refreshMonitorCurrentStatus`): nothing when it has none, or several,
/// since then there is no telling which is current. Written through the record service, so
/// what an update of a monitor sets off runs as in Node; the network devices it watches take
/// the status too.
pub async fn refresh_monitor_current_status(
    deps: &ExecutorDeps,
    monitor_id: Uuid,
) -> Result<(), String> {
    let current: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "currentMonitorStatusId" FROM "Monitor"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let open: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "monitorStatusId" FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1
             AND "endsAt" IS NULL
             AND "deletedAt" IS NULL
           ORDER BY "startsAt" DESC
           LIMIT 2"#,
    )
    .bind(monitor_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let ([Some(status)], Some(current)) = (open.as_slice(), current) else {
        return Ok(());
    };
    if current == Some(*status) {
        return Ok(());
    }
    let mut data = Map::new();
    data.insert(
        "currentMonitorStatusId".to_string(),
        json!(status.to_string()),
    );
    let monitors = table("Monitor")?;
    deps.service
        .update_one_by_id(monitors, monitor_id, data, None, &root())
        .await
        .map_err(|error| error.to_string())?;
    follow_monitor_status(&deps.pool, &[monitor_id]).await;
    Ok(())
}

/// Gives every monitor with no status timeline left its current status back as one open
/// row (`restoreMissingStatusTimelines`), a statement per batch until a batch comes back
/// short. Under a transaction-level advisory lock, so two runs at once never both restore
/// one monitor: the other does nothing. The row starts at the monitor's last status change
/// in its feed, or when it was created, never after `now`; it notifies nobody, writes no
/// feed item, and takes the monitor's monitoring switch as it is now.
pub async fn restore_missing_status_timelines(
    pool: &PgPool,
    now: DateTime<Utc>,
    root_cause: &str,
    batch_size: i64,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let batch_size = batch_size.clamp(1, 10_000);
    let created_before = now - ChronoDuration::minutes(RESTORE_GRACE_PERIOD_IN_MINUTES);
    let mut restored = Vec::new();
    for _ in 0..MAX_ROUNDS {
        let mut tx = pool.begin().await?;
        let may_run: bool = sqlx::query_scalar(
            r#"SELECT pg_try_advisory_xact_lock(
                 hashtext('MonitorStatusTimelineReconciler.restoreMissingStatusTimelines')
               )"#,
        )
        .fetch_one(&mut *tx)
        .await?;
        if !may_run {
            tx.commit().await?;
            break;
        }
        let missing: Vec<(Uuid, Uuid, Uuid, DateTime<Utc>, bool)> = sqlx::query_as(
            r#"SELECT m."_id",
                      m."projectId",
                      m."currentMonitorStatusId",
                      m."createdAt",
                      m."disableActiveMonitoring" IS TRUE
               FROM "Monitor" m
               WHERE m."deletedAt" IS NULL
                 AND m."currentMonitorStatusId" IS NOT NULL
                 AND m."createdAt" < $1
                 AND NOT EXISTS (
                   SELECT 1
                   FROM "MonitorStatusTimeline" t
                   WHERE t."monitorId" = m."_id"
                     AND t."deletedAt" IS NULL
                 )
                 AND EXISTS (
                   SELECT 1
                   FROM "MonitorStatus" s
                   WHERE s."_id" = m."currentMonitorStatusId"
                     AND s."projectId" = m."projectId"
                     AND s."deletedAt" IS NULL
                 )
               ORDER BY m."_id" ASC
               LIMIT $2"#,
        )
        .bind(created_before)
        .bind(batch_size)
        .fetch_all(&mut *tx)
        .await?;
        if missing.is_empty() {
            tx.commit().await?;
            break;
        }
        let mut ids = Vec::with_capacity(missing.len());
        let mut project_ids = Vec::with_capacity(missing.len());
        let mut monitor_ids = Vec::with_capacity(missing.len());
        let mut status_ids = Vec::with_capacity(missing.len());
        let mut created_ats = Vec::with_capacity(missing.len());
        let mut monitoring_offs = Vec::with_capacity(missing.len());
        for (monitor_id, project_id, status_id, created_at, is_monitoring_off) in missing {
            ids.push(Uuid::now_v7());
            project_ids.push(project_id);
            monitor_ids.push(monitor_id);
            status_ids.push(status_id);
            created_ats.push(created_at);
            monitoring_offs.push(is_monitoring_off);
        }
        let batch: Vec<Uuid> = sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatusTimeline" (
                 "_id",
                 "projectId",
                 "monitorId",
                 "monitorStatusId",
                 "isOwnerNotified",
                 "isMonitoringOff",
                 "rootCause",
                 "startsAt",
                 "version", "createdByActorType"
               )
               SELECT missing."id",
                      missing."projectId",
                      missing."monitorId",
                      missing."monitorStatusId",
                      TRUE,
                      missing."isMonitoringOff",
                      $7,
                      LEAST(
                        GREATEST(
                          (
                            SELECT MAX(COALESCE(f."postedAt", f."createdAt"))
                            FROM "MonitorFeed" f
                            WHERE f."monitorId" = missing."monitorId"
                              AND f."monitorFeedEventType" = $8
                              AND f."deletedAt" IS NULL
                          ),
                          missing."monitorCreatedAt"
                        ),
                        $9::timestamptz
                      ),
                      1, 'System'
               FROM unnest($1::uuid[], $2::uuid[], $3::uuid[], $4::uuid[], $5::timestamptz[], $6::bool[])
                 AS missing("id", "projectId", "monitorId", "monitorStatusId", "monitorCreatedAt", "isMonitoringOff")
               RETURNING "monitorId""#,
        )
        .bind(&ids)
        .bind(&project_ids)
        .bind(&monitor_ids)
        .bind(&status_ids)
        .bind(&created_ats)
        .bind(&monitoring_offs)
        .bind(root_cause)
        .bind(MONITOR_STATUS_CHANGED)
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let is_short = batch.len() < usize::try_from(batch_size).unwrap_or(usize::MAX);
        restored.extend(batch);
        if is_short {
            break;
        }
    }
    Ok(restored)
}

/// `Monitor:KeepCurrentStateConsistent`: the repair, the refresh of what it repaired, then
/// the restore, then the creates left unfinished. Each step's failure is logged and fails the run
/// once the others have run.
pub async fn keep_current_state_consistent(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<JobExecutionResult, HandlerError> {
    let mut repaired = 0_u64;
    match repair_stale_open_rows(&deps.pool, STALE_OPEN_ROW_BATCH_SIZE).await {
        Ok(result) => {
            repaired = result.repaired;
            if result.repaired > 0 {
                // A non-zero count once the backlog is cleared means the write path still
                // leaks orphaned open rows.
                tracing::warn!(
                    "{JOB} - repaired {} stale open monitor status timeline row(s) across {} monitor(s) ({} open row(s) examined, {} monitor(s) affected). A non-zero count once the backlog is cleared means the write path is still creating orphaned rows.",
                    result.repaired,
                    result.repaired_monitor_ids.len(),
                    result.scanned,
                    result.monitors_with_stale_rows
                );
            }
            if !result.failed_monitor_ids.is_empty() {
                tracing::error!(
                    "{JOB} - failed to reconcile {} monitor(s): {}",
                    result.failed_monitor_ids.len(),
                    result
                        .failed_monitor_ids
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            let failed_count = result.failed_monitor_ids.len() as u64;
            ctx.report.partial(
                "monitors with stale open status timeline rows",
                failed_count,
                result.monitors_with_stale_rows.saturating_sub(failed_count),
                None,
            );
            // A monitor that failed still has several open rows: refreshing it could pin
            // the wrong status, so failed always wins over repaired.
            let safe_to_refresh: Vec<Uuid> = result
                .repaired_monitor_ids
                .iter()
                .filter(|id| !result.failed_monitor_ids.contains(id))
                .copied()
                .collect();
            let mut refreshes_failed = 0_u64;
            let mut first_error = None;
            for monitor_id in &safe_to_refresh {
                if let Err(error) = refresh_monitor_current_status(deps, *monitor_id).await {
                    tracing::error!(
                        error = %error,
                        "Error in {JOB} job while refreshing current status for monitor {monitor_id}"
                    );
                    refreshes_failed += 1;
                    first_error.get_or_insert(error);
                }
            }
            ctx.report.partial(
                "current status refreshes",
                refreshes_failed,
                (safe_to_refresh.len() as u64).saturating_sub(refreshes_failed),
                first_error,
            );
        }
        Err(error) => {
            tracing::error!(error = %error, "Error in {JOB} job");
            ctx.report.failed(error.to_string());
        }
    }

    let product_name = deps
        .branding
        .product_name()
        .await
        .unwrap_or_else(|| "OneUptime".to_string());
    let root_cause = restored_status_event_root_cause(&product_name);
    let mut restored = 0_u64;
    match restore_missing_status_timelines(&deps.pool, Utc::now(), &root_cause, RESTORE_BATCH_SIZE)
        .await
    {
        Ok(ids) => {
            restored = ids.len() as u64;
            if !ids.is_empty() {
                let named: Vec<String> = ids
                    .iter()
                    .take(MONITORS_NAMED_IN_LOG)
                    .map(ToString::to_string)
                    .collect();
                let unnamed = ids.len() - named.len();
                let more = if unnamed > 0 {
                    format!(" and {unnamed} more")
                } else {
                    String::new()
                };
                tracing::warn!(
                    "{JOB} - restored the current status of {} monitor(s) that had no status timeline left: {}{more}.",
                    ids.len(),
                    named.join(", ")
                );
            }
        }
        Err(error) => {
            tracing::error!(
                error = %error,
                "Error in {JOB} job while restoring the status of monitors with no status timeline"
            );
            ctx.report.failed(error.to_string());
        }
    }

    let mut unfinished = 0_u64;
    match go_on_with_unfinished_monitors(deps).await {
        Ok(found) => unfinished = found,
        Err(error) => {
            tracing::error!(
                error = %error,
                "Error in {JOB} job while looking for monitors whose create came to no end"
            );
            ctx.report.failed(error.to_string());
        }
    }

    Ok(JobExecutionResult {
        records_processed: repaired + restored + unfinished,
        summary: format!(
            "{JOB}: closed {repaired} stale open status timeline row(s), restored the status timeline of {restored} monitor(s) and queued the rest of the create of {unfinished} monitor(s)."
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::JobDeadline;
    use crate::queues::QueueName;
    use crate::test_helpers::seed_row;
    use chrono::Duration as ChronoDuration;
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use serde_json::json;
    use std::sync::Arc;

    #[tokio::test]
    async fn live_pg_keep_current_state_consistent_repairs_open_rows_and_restores_missing_timelines(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(
            pool.clone(),
            pg_service,
            Arc::new(LocalCacheBackend::new(32)) as Arc<dyn CacheBackend>,
        );

        let pid = Uuid::new_v4();
        let pid_str = pid.to_string();
        seed_row(
            &pool,
            &pid_str,
            "Project",
            json!({ "_id": pid, "name": "MST", "slug": "mst" }),
        )
        .await?;
        let st_up = Uuid::new_v4();
        let st_down = Uuid::new_v4();
        seed_row(&pool, &pid_str, "MonitorStatus", json!({ "_id": st_up, "name": "Operational", "slug": "op", "color": "#22c55e", "priority": 1 })).await?;
        seed_row(&pool, &pid_str, "MonitorStatus", json!({ "_id": st_down, "name": "Offline", "slug": "off", "color": "#ef4444", "priority": 2 })).await?;

        let now = Utc::now();
        // Monitor 1: has TWO open MonitorStatusTimeline rows (`endsAt IS NULL`) -> stale earlier row repaired & status refreshed!
        let mon_stale = Uuid::new_v4();
        seed_row(&pool, &pid_str, "Monitor", json!({ "_id": mon_stale, "name": "M1", "slug": "m1", "monitorType": "API", "currentMonitorStatusId": st_up })).await?;
        seed_row(
            &pool,
            &pid_str,
            "MonitorStatusTimeline",
            json!({
                "monitorId": mon_stale, "monitorStatusId": st_up,
                "startsAt": (now - ChronoDuration::hours(2)).to_rfc3339(), "endsAt": null
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "MonitorStatusTimeline",
            json!({
                "monitorId": mon_stale, "monitorStatusId": st_down,
                "startsAt": (now - ChronoDuration::minutes(10)).to_rfc3339(), "endsAt": null
            }),
        )
        .await?;

        // Monitor 2: has ZERO MonitorStatusTimeline rows and created >60m ago -> missing timeline restored!
        let mon_missing = Uuid::new_v4();
        seed_row(&pool, &pid_str, "Monitor", json!({
            "_id": mon_missing, "name": "M2", "slug": "m2", "monitorType": "API",
            "currentMonitorStatusId": st_up, "createdAt": (now - ChronoDuration::hours(2)).to_rfc3339()
        })).await?;

        let ctx = WorkerJobContext::new(JOB, QueueName::Worker, json!({}), JobDeadline::none());
        let res = keep_current_state_consistent(&deps, &ctx).await?;
        assert_eq!(res.records_processed, 2);

        let cur_st: Uuid = sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(mon_stale)
        .fetch_one(&pool)
        .await?;
        assert_eq!(cur_st, st_down);
        let restored_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "MonitorStatusTimeline" WHERE "monitorId" = $1"#,
        )
        .bind(mon_missing)
        .fetch_all(&pool)
        .await?;
        assert_eq!(restored_ids.len(), 1);
        assert_eq!(restored_ids[0].get_version_num(), 7);
        Ok(())
    }
}
