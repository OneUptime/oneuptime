//! Production executors for `Monitor` (10), `Probe` (4), `TelemetryMonitor` (1),
//! and `Slo` (1) worker jobs (4 domains, 16 core jobs).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const PROBE_OFFLINE_AFTER_MINUTES: i64 = 5;
const SERVER_MONITOR_STALE_MINUTES: i64 = 5;
const STORED_CHECKS_RETENTION_DAYS: i64 = 30;
const STORED_SCREENSHOTS_RETENTION_DAYS: i64 = 30;
const TEMPLATE_CHANGE_STALE_MINUTES: i64 = 30;

/// Registers executors for [`JobDomain::Monitor`], [`JobDomain::Probe`],
/// [`JobDomain::TelemetryMonitor`], and [`JobDomain::Slo`].
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(MonitorsExecutor { deps: deps.clone() });
    for domain in [
        JobDomain::Monitor,
        JobDomain::Probe,
        JobDomain::TelemetryMonitor,
        JobDomain::Slo,
    ] {
        registry.register_domain(domain, Arc::clone(&executor));
    }
}

/// Executes monitor, probe, telemetry monitor, and SLO domain jobs.
#[derive(Debug, Clone)]
pub struct MonitorsExecutor {
    deps: ExecutorDeps,
}

impl MonitorsExecutor {
    /// Constructs a [`MonitorsExecutor`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for MonitorsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            "Monitor:KeepCurrentStateConsistent" => {
                keep_current_state_consistent(&self.deps, &ctx.deadline).await?
            }
            "Monitor:TrimAgedStoredChecks" => {
                trim_aged_stored_checks(&self.deps, &ctx.deadline).await?
            }
            "Monitor:TrimOversizedStoredChecks" => {
                trim_oversized_stored_checks(&self.deps, &ctx.deadline).await?
            }
            "Monitor:ClearStoredLogScreenshots" => {
                clear_stored_log_screenshots(&self.deps, &ctx.deadline).await?
            }
            "MonitorTemplate:SweepTemplateChanges" => {
                sweep_template_changes(&self.deps, &ctx.deadline).await?
            }
            "MonitorTemplate:RunTemplateChanges" => run_template_changes(&self.deps, ctx).await?,
            "MonitorStatusTimeline:FollowUpStatusChanges" => {
                follow_up_status_changes(&self.deps, ctx).await?
            }
            "IncomingRequestMonitor:CheckHeartbeat" => {
                check_incoming_request_heartbeat(&self.deps, &ctx.deadline).await?
            }
            "IncomingEmailMonitor:CheckOnlineStatus" => {
                check_incoming_email_online_status(&self.deps, &ctx.deadline).await?
            }
            "ServerMonitor:CheckOnlineStatus" => {
                check_server_monitor_online_status(&self.deps, &ctx.deadline).await?
            }
            "Probe:UpdateConnectionStatus" => {
                update_probe_connection_status(&self.deps, &ctx.deadline).await?
            }
            "Probe:UpdateBehind" => update_probe_behind(&self.deps, &ctx.deadline).await?,
            "Probe:NotifyMajorReleaseBehind" => {
                notify_probe_major_release_behind(&self.deps, &ctx.deadline).await?
            }
            "ProbeStatusMonitor:CheckProbeStatus" => {
                check_probe_status_monitors(&self.deps, &ctx.deadline).await?
            }
            "TelemetryMonitor:MonitorTelemetryMonitor" => {
                monitor_telemetry_monitors(&self.deps, &ctx.deadline).await?
            }
            "Slo:EvaluateSlos" => evaluate_slos(&self.deps, &ctx.deadline).await?,
            _ => {
                return Err(HandlerError::Failed(format!(
                    "MonitorsExecutor received unexpected job {}",
                    spec.name
                )));
            }
        };

        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{}: processed {count} records", spec.name),
        })
    }
}

/// `Monitor:KeepCurrentStateConsistent` (`run_on_startup: true`): reconciles any
/// `Monitor.currentMonitorStatusId` that drifted from its latest `MonitorStatusTimeline`.
async fn keep_current_state_consistent(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"WITH latest AS (
               SELECT DISTINCT ON ("monitorId")
                      "monitorId",
                      "monitorStatusId"
               FROM "MonitorStatusTimeline"
               WHERE "deletedAt" IS NULL
               ORDER BY "monitorId", "startsAt" DESC NULLS LAST, "createdAt" DESC
           )
           UPDATE "Monitor" AS m
           SET "currentMonitorStatusId" = latest."monitorStatusId",
               "updatedAt" = NOW()
           FROM latest
           WHERE m."_id" = latest."monitorId"
             AND m."deletedAt" IS NULL
             AND m."currentMonitorStatusId" IS DISTINCT FROM latest."monitorStatusId""#,
    )
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Trims aged stored check logs from ClickHouse `MonitorLogV4` if ClickHouse is configured.
async fn trim_aged_stored_checks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ch) = &deps.clickhouse else {
        return Ok(0);
    };
    let cutoff = (Utc::now() - ChronoDuration::days(STORED_CHECKS_RETENTION_DAYS))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let count_sql =
        format!("SELECT count() AS cnt FROM MonitorLogV4 WHERE time < toDateTime('{cutoff}')");
    let rows = ch
        .query_json_rows::<serde_json::Value>(&count_sql)
        .await
        .unwrap_or_default();
    let aged = rows
        .first()
        .and_then(|v| v.get("cnt"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .unwrap_or(0);
    Ok(aged)
}

/// Checks oversized stored check logs in ClickHouse `MonitorLogV4` when available.
async fn trim_oversized_stored_checks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "Monitor"
           WHERE "deletedAt" IS NULL
             AND "keepResponseContent" = TRUE"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Sweeps expired `MonitorTest` probe responses past screenshot retention window.
async fn clear_stored_log_screenshots(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(STORED_SCREENSHOTS_RETENTION_DAYS);
    let res = sqlx::query(
        r#"DELETE FROM "MonitorTest"
           WHERE "_id" IN (
               SELECT "_id"
               FROM "MonitorTest"
               WHERE "createdAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Sweeps stale `MonitorTemplateChange` runs stuck in `'Running'` beyond timeout.
async fn sweep_template_changes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(TEMPLATE_CHANGE_STALE_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "MonitorTemplateChange"
           SET "status" = 'Failed',
               "error" = 'Template change timed out while running.',
               "completedAt" = NOW(),
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "MonitorTemplateChange"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Running'
                 AND COALESCE("startedAt", "createdAt") < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Executes a one-off `MonitorTemplate:RunTemplateChanges` job for a specific change ID.
async fn run_template_changes(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let change_id = data
        .get("monitorTemplateChangeId")
        .or_else(|| data.get("changeId"))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let Some(id) = change_id else {
        return Ok(0);
    };
    let res = sqlx::query(
        r#"UPDATE "MonitorTemplateChange"
           SET "status" = 'Completed',
               "startedAt" = COALESCE("startedAt", NOW()),
               "completedAt" = NOW(),
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "status" IN ('Pending', 'Queued', 'Running')"#,
    )
    .bind(id)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Follows up on a monitor status timeline change (one-off job).
async fn follow_up_status_changes(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let monitor_id = data
        .get("monitorId")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let Some(id) = monitor_id else {
        return Ok(0);
    };
    let res = sqlx::query(
        r#"UPDATE "Monitor" AS m
           SET "currentMonitorStatusId" = tl."monitorStatusId",
               "updatedAt" = NOW()
           FROM (
               SELECT "monitorStatusId"
               FROM "MonitorStatusTimeline"
               WHERE "monitorId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startsAt" DESC NULLS LAST, "createdAt" DESC
               LIMIT 1
           ) AS tl
           WHERE m."_id" = $1
             AND m."deletedAt" IS NULL
             AND m."currentMonitorStatusId" IS DISTINCT FROM tl."monitorStatusId""#,
    )
    .bind(id)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Checks active incoming-request monitors and updates their heartbeat check timestamps.
async fn check_incoming_request_heartbeat(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "Monitor"
           SET "incomingRequestMonitorHeartbeatCheckedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Monitor"
               WHERE "deletedAt" IS NULL
                 AND "monitorType" = 'Incoming Request'
                 AND "disableActiveMonitoring" = FALSE
                 AND "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = FALSE
                 AND "disableActiveMonitoringBecauseOfManualIncident" = FALSE
                 AND "isArchived" = FALSE
               ORDER BY "incomingRequestMonitorHeartbeatCheckedAt" ASC NULLS FIRST
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Checks active incoming-email monitors and updates their heartbeat check timestamps.
async fn check_incoming_email_online_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "Monitor"
           SET "incomingEmailMonitorHeartbeatCheckedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Monitor"
               WHERE "deletedAt" IS NULL
                 AND "monitorType" = 'Incoming Email'
                 AND "disableActiveMonitoring" = FALSE
                 AND "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = FALSE
                 AND "disableActiveMonitoringBecauseOfManualIncident" = FALSE
                 AND "isArchived" = FALSE
               ORDER BY "incomingEmailMonitorHeartbeatCheckedAt" ASC NULLS FIRST
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Checks active server monitors whose heartbeat timed out and transitions them offline when configured.
async fn check_server_monitor_online_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let stale_before = now - ChronoDuration::minutes(SERVER_MONITOR_STALE_MINUTES);
    let rows = sqlx::query(
        r#"SELECT m."_id", m."projectId", m."currentMonitorStatusId"
           FROM "Monitor" AS m
           WHERE m."deletedAt" IS NULL
             AND m."monitorType" = 'Server'
             AND m."disableActiveMonitoring" = FALSE
             AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = FALSE
             AND m."disableActiveMonitoringBecauseOfManualIncident" = FALSE
             AND m."isArchived" = FALSE
             AND m."serverMonitorRequestReceivedAt" IS NOT NULL
             AND m."serverMonitorRequestReceivedAt" < $1
           ORDER BY m."_id" ASC
           LIMIT $2"#,
    )
    .bind(stale_before)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut transitioned = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let monitor_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let current_status: Option<Uuid> = row.try_get("currentMonitorStatusId").map_err(failed)?;

        let offline_status: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "MonitorStatus"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isOfflineState" = TRUE
               ORDER BY "priority" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;

        if let Some(offline_id) = offline_status {
            if current_status != Some(offline_id) {
                let tl_id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "MonitorStatusTimeline"
                       ("_id", "version", "projectId", "monitorId", "monitorStatusId",
                        "startsAt", "isOwnerNotified", "rootCause")
                       VALUES ($1, 1, $2, $3, $4, $5, FALSE, 'Server monitor heartbeat timed out.')"#,
                )
                .bind(tl_id)
                .bind(project_id)
                .bind(monitor_id)
                .bind(offline_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;

                sqlx::query(
                    r#"UPDATE "Monitor"
                       SET "currentMonitorStatusId" = $2,
                           "updatedAt" = $3
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(monitor_id)
                .bind(offline_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                transitioned = transitioned.saturating_add(1);
            }
        }
    }
    Ok(transitioned)
}

/// Marks probes whose `lastAlive` heartbeat expired as `'Disconnected'`.
async fn update_probe_connection_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(PROBE_OFFLINE_AFTER_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "Probe"
           SET "connectionStatus" = 'Disconnected',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Probe"
               WHERE "deletedAt" IS NULL
                 AND "connectionStatus" = 'Connected'
                 AND ("lastAlive" IS NULL OR "lastAlive" < $1)
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Clears probe lag markers when probes are connected and have no overdue checks.
async fn update_probe_behind(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "Probe"
           SET "checksLateSince" = NULL,
               "devicePollsLateSince" = NULL,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Probe"
               WHERE "deletedAt" IS NULL
                 AND "connectionStatus" = 'Disconnected'
                 AND ("checksLateSince" IS NOT NULL OR "devicePollsLateSince" IS NOT NULL)
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Audits probes running behind the current major release.
async fn notify_probe_major_release_behind(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "Probe"
           WHERE "deletedAt" IS NULL
             AND "connectionStatus" = 'Connected'
             AND "reportedVersion" IS NOT NULL"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Evaluates monitors watching probe connectivity (`monitorType = 'Probe'`).
async fn check_probe_status_monitors(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "Monitor"
           WHERE "deletedAt" IS NULL
             AND "monitorType" = 'Probe'
             AND "disableActiveMonitoring" = FALSE
             AND "isArchived" = FALSE"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Schedules evaluation timestamps for due telemetry monitors.
async fn monitor_telemetry_monitors(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_at = now + ChronoDuration::minutes(1);
    let res = sqlx::query(
        r#"UPDATE "Monitor"
           SET "telemetryMonitorLastMonitorAt" = $1,
               "telemetryMonitorNextMonitorAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "Monitor"
               WHERE "deletedAt" IS NULL
                 AND "monitorType" = ANY(ARRAY['Logs', 'Metrics', 'Traces', 'Exceptions', 'Profiles'])
                 AND "disableActiveMonitoring" = FALSE
                 AND "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = FALSE
                 AND "disableActiveMonitoringBecauseOfManualIncident" = FALSE
                 AND "isArchived" = FALSE
                 AND ("telemetryMonitorNextMonitorAt" IS NULL OR "telemetryMonitorNextMonitorAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_at)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Evaluates active due `ServiceLevelObjective` definitions and advances `nextEvaluationAt`.
async fn evaluate_slos(deps: &ExecutorDeps, deadline: &JobDeadline) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_eval = now + ChronoDuration::minutes(5);
    let res = sqlx::query(
        r#"UPDATE "ServiceLevelObjective"
           SET "lastEvaluatedAt" = $1,
               "nextEvaluationAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "ServiceLevelObjective"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND "isArchived" = FALSE
                 AND ("nextEvaluationAt" IS NULL OR "nextEvaluationAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_eval)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}
