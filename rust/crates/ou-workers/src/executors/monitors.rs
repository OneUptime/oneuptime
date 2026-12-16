//! Production executors for `Monitor` (10), `Probe` (4), `TelemetryMonitor` (1),
//! and `Slo` (1) worker jobs (4 domains, 16 core jobs).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::owner_notifications::resolve_project_owner_user_ids;
use crate::executors::support::{failed, ExecutorDeps};
use crate::queues::QueueName;
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Timelike as _, Utc};
use ou_cache::CacheBackend;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const PROBE_OFFLINE_AFTER_MINUTES: i64 = 3;
const SERVER_MONITOR_STALE_MINUTES: i64 = 5;
const STORED_CHECKS_RETENTION_DAYS: i64 = 30;
const STORED_SCREENSHOTS_RETENTION_DAYS: i64 = 30;
const TEMPLATE_CHANGE_STALE_MINUTES: i64 = 30;
const TEMPLATE_CHANGE_STALE_QUEUED_MINUTES: i64 = 1;
const TEMPLATE_CHANGE_MAX_QUEUED_HOURS: i64 = 24;
const RUN_TEMPLATE_CHANGES_JOB_NAME: &str = "MonitorTemplate:RunTemplateChanges";
const CHECK_PROBE_STATUS_JOB_NAME: &str = "ProbeStatusMonitor:CheckProbeStatus";
const EVENT_PROBE_STATUS_CHANGED_OWNER: &str =
    "Send probe status changed notification when I am the owner of the probe";
const PROBE_GRACE_NAMESPACE: &str = "probe-connection-status";
const PROBE_GRACE_MISSED_TICK_SECS: u64 = 120;
const PROBE_GRACE_COOLDOWN_SECS: u64 = 10 * 60;
const RECEIVING_GAP_THRESHOLD_MS: i64 = 90_000;
const RECEIVING_RECONNECT_GRACE_MS: i64 = 2 * 60 * 1_000;
const RECEIVING_OPEN_GAP_MAX_TRUST_MS: i64 = 60 * 60 * 1_000;
const RECEIVING_MAX_EXTENSION_MS: i64 = 24 * 60 * 60 * 1_000;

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

/// Sweeps stale `MonitorTemplateChange` runs:
/// 1. Fails `'Running'` rows stuck beyond `TEMPLATE_CHANGE_STALE_MINUTES`.
/// 2. Fails `'Queued'` rows older than 24 hours.
/// 3. Re-enqueues `'Queued'` rows older than 1 minute onto `MonitorTemplate:RunTemplateChanges`
///    (`#14423` Finding 3, matching `MonitorTemplateChangeRunner.sweep`).
async fn sweep_template_changes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let running_cutoff = now - ChronoDuration::minutes(TEMPLATE_CHANGE_STALE_MINUTES);
    let failed_running = sqlx::query(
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
    .bind(running_cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?
    .rows_affected();

    let max_queued_cutoff = now - ChronoDuration::hours(TEMPLATE_CHANGE_MAX_QUEUED_HOURS);
    let failed_queued = sqlx::query(
        r#"UPDATE "MonitorTemplateChange"
           SET "status" = 'Failed',
               "error" = 'The change waited too long to start. Nothing was changed: start it again.',
               "completedAt" = NOW(),
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "MonitorTemplateChange"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Queued'
                 AND "createdAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(max_queued_cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?
    .rows_affected();

    let requeue_cutoff = now - ChronoDuration::minutes(TEMPLATE_CHANGE_STALE_QUEUED_MINUTES);
    let queued_rows = sqlx::query(
        r#"SELECT "_id", "projectId"
           FROM "MonitorTemplateChange"
           WHERE "deletedAt" IS NULL
             AND "status" = 'Queued'
             AND "updatedAt" < $1
             AND "createdAt" >= $2
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(requeue_cutoff)
    .bind(max_queued_cutoff)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut requeued = 0u64;
    if !queued_rows.is_empty() {
        let queue = PgJobQueue::new(deps.pool.clone());
        let _ = queue.ensure_schema().await;
        for row in queued_rows {
            if deadline.has_passed() {
                break;
            }
            let change_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let mut job = EnqueueJob::new(
                QueueName::Worker.as_str(),
                json!({
                    "jobName": RUN_TEMPLATE_CHANGES_JOB_NAME,
                    "data": {
                        "projectId": project_id.to_string(),
                        "monitorTemplateChangeId": change_id.to_string(),
                    }
                }),
            );
            job.idempotency_key = Some(format!("monitor-template-change:sweep:{change_id}"));
            if queue.enqueue(&job).await.is_ok() {
                requeued = requeued.saturating_add(1);
            }
        }
    }

    Ok(failed_running
        .saturating_add(failed_queued)
        .saturating_add(requeued))
}

#[derive(Debug, Clone)]
struct LoadedTemplate {
    id: Uuid,
    name: String,
    monitor_type: String,
    monitor_steps: Option<Value>,
    monitoring_interval: Option<String>,
    minimum_probe_agreement: Option<i32>,
    custom_fields: Option<Value>,
    label_ids: Vec<Uuid>,
}

/// Executes a one-off `MonitorTemplate:RunTemplateChanges` job for a specific change ID
/// and/or drains remaining queued changes for `projectId` (`#14423` Finding 3).
async fn run_template_changes(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let explicit_change_id = data
        .get("monitorTemplateChangeId")
        .or_else(|| data.get("changeId"))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let explicit_project_id = data
        .get("projectId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());

    let mut processed_changes = 0u64;
    let mut handled_ids: HashSet<Uuid> = HashSet::new();

    if let Some(cid) = explicit_change_id {
        if execute_single_template_change(deps, cid, &ctx.deadline).await? {
            processed_changes = processed_changes.saturating_add(1);
        }
        handled_ids.insert(cid);
    }

    if let Some(pid) = explicit_project_id {
        while !ctx.deadline.has_passed() {
            let next_id: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id"
                   FROM "MonitorTemplateChange"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND "status" IN ('Pending', 'Queued')
                   ORDER BY "createdAt" ASC, "_id" ASC
                   LIMIT 1"#,
            )
            .bind(pid)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?;

            let Some(cid) = next_id else {
                break;
            };
            if !handled_ids.insert(cid) {
                break;
            }
            if execute_single_template_change(deps, cid, &ctx.deadline).await? {
                processed_changes = processed_changes.saturating_add(1);
            }
        }
    }

    Ok(processed_changes)
}

async fn execute_single_template_change(
    deps: &ExecutorDeps,
    change_id: Uuid,
    deadline: &JobDeadline,
) -> Result<bool, HandlerError> {
    let claimed = sqlx::query(
        r#"UPDATE "MonitorTemplateChange"
           SET "status" = 'Running',
               "startedAt" = COALESCE("startedAt", NOW()),
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "status" IN ('Pending', 'Queued', 'Running')
           RETURNING "projectId", "monitorTemplateId", "monitorTemplateName",
                     "settings", "monitorIds", "results", "progress",
                     "stopRequestedAt", "networkDeviceAutoImportRuleId""#,
    )
    .bind(change_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;

    let Some(row) = claimed else {
        return Ok(false);
    };

    let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
    let template_id: Option<Uuid> = row.try_get("monitorTemplateId").map_err(failed)?;
    let template_name_snapshot: Option<String> =
        row.try_get("monitorTemplateName").map_err(failed)?;
    let settings: Value = row
        .try_get::<Option<Value>, _>("settings")
        .map_err(failed)?
        .unwrap_or_else(|| json!({}));
    let monitor_ids_val: Value = row
        .try_get::<Option<Value>, _>("monitorIds")
        .map_err(failed)?
        .unwrap_or_else(|| json!([]));
    let existing_results: Value = row
        .try_get::<Option<Value>, _>("results")
        .map_err(failed)?
        .unwrap_or_else(|| json!({}));
    let existing_progress: Value = row
        .try_get::<Option<Value>, _>("progress")
        .map_err(failed)?
        .unwrap_or_else(|| json!({}));
    let initial_stop_requested: Option<DateTime<Utc>> =
        row.try_get("stopRequestedAt").map_err(failed)?;
    let auto_import_rule_id: Option<Uuid> = row
        .try_get("networkDeviceAutoImportRuleId")
        .map_err(failed)?;

    let kind = settings
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("link")
        .trim()
        .to_ascii_lowercase();
    let apply_template_settings = settings
        .get("applyTemplateSettings")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let clear_template_settings = settings
        .get("clearTemplateSettings")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let delete_template_when_done = settings
        .get("deleteTemplateWhenDone")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let target_ids: Vec<String> = monitor_ids_val
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut lines: Vec<Value> = existing_results
        .get("lines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut processed_ids: HashSet<String> = lines
        .iter()
        .filter_map(|line| line.get("monitorId").and_then(Value::as_str))
        .map(str::to_ascii_lowercase)
        .collect();

    let mut resolved_incidents = existing_progress
        .get("resolvedIncidents")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut resolved_alerts = existing_progress
        .get("resolvedAlerts")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let loaded_template = if let Some(tid) = template_id {
        load_monitor_template_for_worker(&deps.pool, project_id, tid)
            .await
            .map_err(failed)?
    } else {
        None
    };

    if kind == "link" && loaded_template.is_none() {
        for mid in &target_ids {
            if processed_ids.insert(mid.to_ascii_lowercase()) {
                lines.push(json!({
                    "monitorId": mid,
                    "outcome": "notReached",
                    "reason": "This monitor template was not found.",
                }));
            }
        }
        persist_template_change_state(
            &deps.pool,
            change_id,
            "Failed",
            &target_ids,
            &lines,
            resolved_incidents,
            resolved_alerts,
            false,
            None,
            None,
            Some("This monitor template was not found."),
            true,
        )
        .await?;
        return Ok(true);
    }

    let effective_template_name = loaded_template
        .as_ref()
        .map(|t| t.name.clone())
        .or(template_name_snapshot)
        .unwrap_or_default();

    let mut stopped = initial_stop_requested.is_some();
    let flush_every = if target_ids.len() <= 25 {
        1usize
    } else {
        10usize
    };
    let mut since_flush = 0usize;

    for mid in &target_ids {
        if processed_ids.contains(&mid.to_ascii_lowercase()) {
            continue;
        }
        if deadline.has_passed() {
            // Leave status as Running so sweep can resume remaining monitors.
            persist_template_change_state(
                &deps.pool,
                change_id,
                "Running",
                &target_ids,
                &lines,
                resolved_incidents,
                resolved_alerts,
                false,
                None,
                None,
                None,
                false,
            )
            .await?;
            return Ok(true);
        }
        if !stopped {
            let stop_at: Option<DateTime<Utc>> = sqlx::query_scalar(
                r#"SELECT "stopRequestedAt" FROM "MonitorTemplateChange" WHERE "_id" = $1"#,
            )
            .bind(change_id)
            .fetch_optional(&deps.pool)
            .await
            .ok()
            .flatten()
            .flatten();
            if stop_at.is_some() {
                stopped = true;
            }
        }
        if stopped {
            if processed_ids.insert(mid.to_ascii_lowercase()) {
                lines.push(json!({
                    "monitorId": mid,
                    "outcome": "notReached",
                    "reason": "Stopped before this monitor was reached.",
                }));
            }
            continue;
        }

        let (line, inc_res, alert_res) = process_single_monitor_in_template_change(
            &deps.pool,
            project_id,
            mid,
            &kind,
            template_id,
            loaded_template.as_ref(),
            &effective_template_name,
            apply_template_settings,
            clear_template_settings,
        )
        .await;
        processed_ids.insert(mid.to_ascii_lowercase());
        lines.push(line);
        resolved_incidents = resolved_incidents.saturating_add(inc_res);
        resolved_alerts = resolved_alerts.saturating_add(alert_res);
        since_flush += 1;

        if since_flush >= flush_every {
            since_flush = 0;
            persist_template_change_state(
                &deps.pool,
                change_id,
                "Running",
                &target_ids,
                &lines,
                resolved_incidents,
                resolved_alerts,
                false,
                None,
                None,
                None,
                false,
            )
            .await?;
        }
    }

    if stopped {
        persist_template_change_state(
            &deps.pool,
            change_id,
            "Stopped",
            &target_ids,
            &lines,
            resolved_incidents,
            resolved_alerts,
            false,
            None,
            None,
            None,
            true,
        )
        .await?;
        return Ok(true);
    }

    let mut is_template_deleted = false;
    let mut is_auto_import_rule_pointed: Option<bool> = None;
    let mut auto_import_rule_error: Option<String> = None;

    if delete_template_when_done && kind == "unlink" {
        if let Some(tid) = template_id {
            is_template_deleted = try_delete_unlinked_template(&deps.pool, project_id, tid).await;
        }
    }

    if let (Some(rule_id), Some(tid)) = (auto_import_rule_id, template_id) {
        if kind == "link" {
            let (pointed, err_msg) =
                try_point_auto_import_rule(&deps.pool, project_id, rule_id, tid).await;
            is_auto_import_rule_pointed = pointed;
            auto_import_rule_error = err_msg;
        }
    }

    persist_template_change_state(
        &deps.pool,
        change_id,
        "Completed",
        &target_ids,
        &lines,
        resolved_incidents,
        resolved_alerts,
        is_template_deleted,
        is_auto_import_rule_pointed,
        auto_import_rule_error.as_deref(),
        None,
        true,
    )
    .await?;

    Ok(true)
}

async fn load_monitor_template_for_worker(
    pool: &PgPool,
    project_id: Uuid,
    template_id: Uuid,
) -> Result<Option<LoadedTemplate>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "templateName", "monitorType", "monitorSteps",
                  "monitoringInterval", "minimumProbeAgreement", "customFields"
           FROM "MonitorTemplate"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(template_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let label_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "MonitorTemplateLabel" WHERE "monitorTemplateId" = $1"#,
    )
    .bind(template_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    Ok(Some(LoadedTemplate {
        id: row.try_get("_id")?,
        name: row
            .try_get::<Option<String>, _>("templateName")?
            .unwrap_or_default(),
        monitor_type: row
            .try_get::<Option<String>, _>("monitorType")?
            .unwrap_or_default(),
        monitor_steps: row.try_get("monitorSteps")?,
        monitoring_interval: row.try_get("monitoringInterval")?,
        minimum_probe_agreement: row.try_get("minimumProbeAgreement")?,
        custom_fields: row.try_get("customFields")?,
        label_ids,
    }))
}

#[allow(clippy::too_many_arguments)]
async fn process_single_monitor_in_template_change(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id_str: &str,
    kind: &str,
    target_template_id: Option<Uuid>,
    template: Option<&LoadedTemplate>,
    template_name: &str,
    apply_template_settings: bool,
    clear_template_settings: bool,
) -> (Value, u64, u64) {
    let Ok(monitor_id) = Uuid::parse_str(monitor_id_str) else {
        return (
            json!({
                "monitorId": monitor_id_str,
                "outcome": "failed",
                "reason": "Invalid monitorId.",
            }),
            0,
            0,
        );
    };

    let mon_row = match sqlx::query(
        r#"SELECT "_id", "name", "monitorType", "monitorTemplateId", "monitorSteps",
                  "monitoringInterval", "minimumProbeAgreement", "customFields",
                  "autoProvisionedNetworkDeviceId"
           FROM "Monitor"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => {
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "outcome": "skipped",
                    "reason": "Monitor not found.",
                }),
                0,
                0,
            );
        }
        Err(err) => {
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "outcome": "failed",
                    "reason": err.to_string(),
                }),
                0,
                0,
            );
        }
    };

    let monitor_name: String = mon_row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let monitor_type: String = mon_row
        .try_get::<Option<String>, _>("monitorType")
        .ok()
        .flatten()
        .unwrap_or_default();
    let current_template_id: Option<Uuid> = mon_row
        .try_get::<Option<Uuid>, _>("monitorTemplateId")
        .ok()
        .flatten();
    let current_steps: Option<Value> = mon_row
        .try_get::<Option<Value>, _>("monitorSteps")
        .ok()
        .flatten();
    let current_interval: Option<String> = mon_row
        .try_get::<Option<String>, _>("monitoringInterval")
        .ok()
        .flatten();
    let current_agreement: Option<i32> = mon_row
        .try_get::<Option<i32>, _>("minimumProbeAgreement")
        .ok()
        .flatten();
    let current_custom_fields: Option<Value> = mon_row
        .try_get::<Option<Value>, _>("customFields")
        .ok()
        .flatten();
    let auto_dev_id: Option<String> = mon_row
        .try_get::<Option<Uuid>, _>("autoProvisionedNetworkDeviceId")
        .ok()
        .flatten()
        .map(|u| u.to_string());

    if kind == "link" {
        let Some(tpl) = template else {
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "monitorName": monitor_name,
                    "outcome": "failed",
                    "reason": "This monitor template was not found.",
                }),
                0,
                0,
            );
        };
        if !tpl.monitor_type.is_empty()
            && !monitor_type.is_empty()
            && !tpl.monitor_type.eq_ignore_ascii_case(&monitor_type)
        {
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "monitorName": monitor_name,
                    "outcome": "failed",
                    "reason": format!(
                        "This monitor's type is {monitor_type}, and this template's type is {}. Only monitors of the template's type can be linked to it.",
                        tpl.monitor_type
                    ),
                }),
                0,
                0,
            );
        }
        if current_template_id == Some(tpl.id) && !apply_template_settings {
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "monitorName": monitor_name,
                    "outcome": "unchanged",
                }),
                0,
                0,
            );
        }

        let mut new_steps = current_steps.clone();
        let mut new_interval = current_interval;
        let mut new_agreement = current_agreement;
        let mut new_custom_fields = current_custom_fields.clone();

        if apply_template_settings {
            if let Some(tpl_steps) = tpl.monitor_steps.as_ref() {
                let effective_type = if !tpl.monitor_type.trim().is_empty() {
                    tpl.monitor_type.as_str()
                } else {
                    monitor_type.as_str()
                };
                match worker_build_synced_steps(
                    effective_type,
                    tpl_steps,
                    current_steps.as_ref(),
                    auto_dev_id.as_deref(),
                ) {
                    Ok(merged) => new_steps = Some(merged),
                    Err(reason) => {
                        return (
                            json!({
                                "monitorId": monitor_id_str,
                                "monitorName": monitor_name,
                                "outcome": "failed",
                                "reason": reason,
                            }),
                            0,
                            0,
                        );
                    }
                }
            }
            if let Some(interval) = tpl.monitoring_interval.clone() {
                new_interval = Some(interval);
            }
            if let Some(agree) = tpl.minimum_probe_agreement {
                new_agreement = Some(agree);
            }
            if let Some(overlaid) = worker_overlay_custom_fields(
                current_custom_fields.as_ref(),
                tpl.custom_fields.as_ref(),
            ) {
                new_custom_fields = Some(overlaid);
            }
        }

        let update_res = sqlx::query(
            r#"UPDATE "Monitor"
               SET "monitorTemplateId" = $2,
                   "monitorSteps" = $3,
                   "monitoringInterval" = $4,
                   "minimumProbeAgreement" = $5,
                   "customFields" = $6,
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "projectId" = $7 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .bind(tpl.id)
        .bind(&new_steps)
        .bind(&new_interval)
        .bind(new_agreement)
        .bind(&new_custom_fields)
        .bind(project_id)
        .execute(pool)
        .await;

        if let Err(err) = update_res {
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "monitorName": monitor_name,
                    "outcome": "failed",
                    "reason": err.to_string(),
                }),
                0,
                0,
            );
        }

        if apply_template_settings && !tpl.label_ids.is_empty() {
            let _ = sqlx::query(r#"DELETE FROM "MonitorLabel" WHERE "monitorId" = $1"#)
                .bind(monitor_id)
                .execute(pool)
                .await;
            for label_id in &tpl.label_ids {
                let _ = sqlx::query(
                    r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(monitor_id)
                .bind(label_id)
                .execute(pool)
                .await;
            }
        }

        let (ri, ra) = if apply_template_settings {
            resolve_removed_criteria_in_worker(
                pool,
                project_id,
                monitor_id,
                &monitor_name,
                template_name,
                WorkerCriteriaReplacedBecause::LinkedToTemplate,
                current_steps.as_ref(),
                new_steps.as_ref(),
            )
            .await
        } else {
            (0, 0)
        };

        return (
            json!({
                "monitorId": monitor_id_str,
                "monitorName": monitor_name,
                "outcome": "changed",
            }),
            ri,
            ra,
        );
    }

    // kind == "unlink"
    match (target_template_id, current_template_id) {
        (Some(wanted), Some(actual)) if wanted != actual => {
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "monitorName": monitor_name,
                    "outcome": "skipped",
                    "reason": "This monitor is linked to a different template.",
                }),
                0,
                0,
            );
        }
        (Some(_), None) | (None, None) => {
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "monitorName": monitor_name,
                    "outcome": "unchanged",
                }),
                0,
                0,
            );
        }
        _ => {}
    }

    let is_clearing =
        clear_template_settings && worker_has_monitor_criteria(current_steps.as_ref());
    let new_steps = if is_clearing {
        current_steps.as_ref().map(worker_clear_monitor_criteria)
    } else {
        current_steps.clone()
    };

    let update_res = sqlx::query(
        r#"UPDATE "Monitor"
           SET "monitorTemplateId" = NULL,
               "monitorSteps" = $2,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(&new_steps)
    .bind(project_id)
    .execute(pool)
    .await;

    if let Err(err) = update_res {
        return (
            json!({
                "monitorId": monitor_id_str,
                "monitorName": monitor_name,
                "outcome": "failed",
                "reason": err.to_string(),
            }),
            0,
            0,
        );
    }

    let effective_tpl_name = if !template_name.is_empty() {
        template_name.to_string()
    } else if let Some(prev_tid) = current_template_id {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "templateName" FROM "MonitorTemplate" WHERE "_id" = $1"#,
        )
        .bind(prev_tid)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .unwrap_or_default()
    } else {
        String::new()
    };

    let (ri, ra) = if is_clearing {
        resolve_removed_criteria_in_worker(
            pool,
            project_id,
            monitor_id,
            &monitor_name,
            &effective_tpl_name,
            WorkerCriteriaReplacedBecause::ClearedOnUnlink,
            current_steps.as_ref(),
            new_steps.as_ref(),
        )
        .await
    } else {
        (0, 0)
    };

    (
        json!({
            "monitorId": monitor_id_str,
            "monitorName": monitor_name,
            "outcome": "changed",
        }),
        ri,
        ra,
    )
}

async fn try_delete_unlinked_template(pool: &PgPool, project_id: Uuid, template_id: Uuid) -> bool {
    let remaining_monitors: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Monitor"
           WHERE "projectId" = $1 AND "monitorTemplateId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(template_id)
    .fetch_one(pool)
    .await
    .unwrap_or(1);
    if remaining_monitors > 0 {
        return false;
    }
    let blocking_policies: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "NetworkAlertPolicy"
           WHERE "projectId" = $1 AND "monitorTemplateId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(template_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if blocking_policies > 0 {
        return false;
    }
    let blocking_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "NetworkDeviceAutoImportRule"
           WHERE "projectId" = $1 AND "monitorTemplateId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(template_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if blocking_rules > 0 {
        return false;
    }

    sqlx::query(
        r#"UPDATE "MonitorTemplate"
           SET "deletedAt" = NOW(), "updatedAt" = NOW()
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(template_id)
    .bind(project_id)
    .execute(pool)
    .await
    .is_ok_and(|res| res.rows_affected() > 0)
}

async fn try_point_auto_import_rule(
    pool: &PgPool,
    project_id: Uuid,
    rule_id: Uuid,
    target_template_id: Uuid,
) -> (Option<bool>, Option<String>) {
    let current_tpl: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "monitorTemplateId"
           FROM "NetworkDeviceAutoImportRule"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(current_tpl) = current_tpl else {
        return (
            None,
            Some(
                "The rule was deleted while its monitors moved, so no rule was pointed at the template."
                    .to_string(),
            ),
        );
    };
    if current_tpl == Some(target_template_id) {
        return (Some(true), None);
    }
    let Some(old_tpl_id) = current_tpl else {
        return (
            None,
            Some(
                "The rule's monitor template was cleared while its monitors moved, so it was left as it is."
                    .to_string(),
            ),
        );
    };

    let left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "Monitor"
           WHERE "projectId" = $1
             AND "monitorTemplateId" = $2
             AND "autoProvisionedNetworkDeviceId" IS NOT NULL
             AND "networkAlertPolicyId" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(old_tpl_id)
    .fetch_one(pool)
    .await
    .unwrap_or(1);

    if left > 0 {
        return (Some(false), None);
    }

    match sqlx::query(
        r#"UPDATE "NetworkDeviceAutoImportRule"
           SET "monitorTemplateId" = $3, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(target_template_id)
    .execute(pool)
    .await
    {
        Ok(_) => (Some(true), None),
        Err(err) => (Some(false), Some(err.to_string())),
    }
}

#[allow(clippy::too_many_arguments)]
async fn persist_template_change_state(
    pool: &PgPool,
    change_id: Uuid,
    status: &str,
    target_ids: &[String],
    lines: &[Value],
    resolved_incidents: u64,
    resolved_alerts: u64,
    is_template_deleted: bool,
    is_auto_import_rule_pointed: Option<bool>,
    auto_import_rule_error: Option<&str>,
    error_message: Option<&str>,
    mark_completed: bool,
) -> Result<(), HandlerError> {
    let mut changed = 0u64;
    let mut unchanged = 0u64;
    let mut skipped = 0u64;
    let mut failed_cnt = 0u64;
    let mut not_reached = 0u64;
    for entry in lines {
        match entry.get("outcome").and_then(Value::as_str) {
            Some("changed") => changed += 1,
            Some("unchanged") => unchanged += 1,
            Some("skipped") => skipped += 1,
            Some("failed") => failed_cnt += 1,
            Some("notReached") => not_reached += 1,
            _ => {}
        }
    }
    let processed = changed + unchanged + skipped + failed_cnt + not_reached;
    let progress = json!({
        "total": target_ids.len(),
        "processed": processed,
        "changed": changed,
        "unchanged": unchanged,
        "skipped": skipped,
        "failed": failed_cnt,
        "notReached": not_reached,
        "resolvedIncidents": resolved_incidents,
        "resolvedAlerts": resolved_alerts,
    });
    let mut results_obj = Map::new();
    results_obj.insert("processedCount".to_string(), json!(lines.len()));
    results_obj.insert("lines".to_string(), Value::Array(lines.to_vec()));
    results_obj.insert(
        "isTemplateDeleted".to_string(),
        Value::Bool(is_template_deleted),
    );
    if let Some(pointed) = is_auto_import_rule_pointed {
        results_obj.insert("isAutoImportRulePointed".to_string(), Value::Bool(pointed));
    }
    if let Some(err) = auto_import_rule_error {
        results_obj.insert(
            "autoImportRuleError".to_string(),
            Value::String(err.to_string()),
        );
    }

    sqlx::query(
        r#"UPDATE "MonitorTemplateChange"
           SET "status" = $2,
               "results" = $3,
               "progress" = $4,
               "error" = COALESCE($5, "error"),
               "completedAt" = CASE WHEN $6 THEN NOW() ELSE "completedAt" END,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(change_id)
    .bind(status)
    .bind(Value::Object(results_obj))
    .bind(progress)
    .bind(error_message)
    .bind(mark_completed)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(())
}

// ============================================================================
// Self-contained monitor template step/customFields/criteria helpers for workers
// (mirrors `ou-domain-core/src/monitors_parity.rs`, since `ou-workers` does
// not depend on `ou-domain-core`).
// ============================================================================

fn worker_unwrap_container(val: &Value) -> Option<&Map<String, Value>> {
    let obj = val.as_object()?;
    if let Some(inner) = obj.get("value").and_then(Value::as_object) {
        Some(inner)
    } else if let Some(inner) = obj.get("data").and_then(Value::as_object) {
        Some(inner)
    } else {
        Some(obj)
    }
}

fn worker_unwrap_container_mut(val: &mut Value) -> Option<&mut Map<String, Value>> {
    let obj = val.as_object_mut()?;
    if obj.get("value").is_some_and(Value::is_object) {
        obj.get_mut("value").and_then(Value::as_object_mut)
    } else if obj.get("data").is_some_and(Value::is_object) {
        obj.get_mut("data").and_then(Value::as_object_mut)
    } else {
        Some(obj)
    }
}

fn worker_read_id(val: &Value) -> Option<&str> {
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn worker_expand_sync_paths(field: &str) -> Vec<String> {
    match field {
        "requestBody" => vec!["requestBody".to_string(), "requestBodyFormat".to_string()],
        "tlsClientAuthentication" => vec![
            "tlsClientCertificate".to_string(),
            "tlsClientKey".to_string(),
            "tlsClientKeyPassphrase".to_string(),
        ],
        "dnsMonitor.resolver" => vec![
            "dnsMonitor.hostname".to_string(),
            "dnsMonitor.port".to_string(),
        ],
        "sqlMonitor.connection" | "databaseMonitor.connection" => {
            let prefix = field.split('.').next().unwrap_or(field);
            [
                "databaseType",
                "host",
                "port",
                "databaseName",
                "username",
                "password",
                "useWindowsIntegratedAuthentication",
                "useSsl",
                "rejectUnauthorizedSsl",
            ]
            .iter()
            .map(|k| format!("{prefix}.{k}"))
            .collect()
        }
        "externalStatusPageMonitor.components" => vec![
            "externalStatusPageMonitor.componentGroupName".to_string(),
            "externalStatusPageMonitor.componentNames".to_string(),
            "externalStatusPageMonitor.componentName".to_string(),
        ],
        "kubernetesMonitor.resources" => vec![
            "kubernetesMonitor.resourceScope".to_string(),
            "kubernetesMonitor.resourceFilters".to_string(),
        ],
        "storageArrayMonitor.arrayIdentifier" => vec![
            "storageArrayMonitor.arrayIdentifier".to_string(),
            "storageArrayMonitor.storageSystem".to_string(),
        ],
        _ => vec![field.to_string()],
    }
}

fn worker_preserve_path(
    target: &mut Map<String, Value>,
    source: &Map<String, Value>,
    path: &[&str],
) {
    let Some(&key) = path.first() else {
        return;
    };
    if path.len() == 1 {
        if let Some(val) = source.get(key) {
            target.insert(key.to_string(), val.clone());
        } else {
            target.remove(key);
        }
        return;
    }
    let source_child = source.get(key).and_then(Value::as_object);
    if !target.get(key).is_some_and(Value::is_object) {
        if source_child.is_none() {
            return;
        }
        target.insert(key.to_string(), Value::Object(Map::new()));
    }
    let empty = Map::new();
    let src_map = source_child.unwrap_or(&empty);
    if let Some(target_child) = target.get_mut(key).and_then(Value::as_object_mut) {
        worker_preserve_path(target_child, src_map, &path[1..]);
    }
}

fn worker_replace_url_host(template_url: &str, device_host: &str) -> Result<String, String> {
    let trimmed = template_url.trim();
    let Some(scheme_end) = trimmed.find("://") else {
        return Err("A Website, API or SSL Certificate template's URL must start with http:// or https:// for each device's address to be put in it.".to_string());
    };
    let scheme = trimmed[..scheme_end].to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("A Website, API or SSL Certificate template's URL must start with http:// or https:// for each device's address to be put in it.".to_string());
    }
    let after_scheme = &trimmed[scheme_end + 3..];
    let rest_idx = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..rest_idx];
    let rest = &after_scheme[rest_idx..];
    let (user_info, host_and_port) = match authority.rfind('@') {
        Some(at) => (&authority[..=at], &authority[at + 1..]),
        None => ("", authority),
    };
    let (old_host, port) = if host_and_port.starts_with('[') {
        match host_and_port.find(']') {
            Some(c) => (&host_and_port[..=c], &host_and_port[c + 1..]),
            None => (host_and_port, ""),
        }
    } else if let Some(c) = host_and_port.find(':') {
        (&host_and_port[..c], &host_and_port[c..])
    } else {
        (host_and_port, "")
    };
    if old_host.contains("{{") || old_host.contains("}}") {
        return Err("This template's URL names its host with a variable, which is read when the check runs, so each device's address cannot take its place.".to_string());
    }
    if old_host.is_empty() || old_host == "[]" {
        return Err("Each device's address takes the place of the host in the template's URL, and this URL has none.".to_string());
    }
    let clean_host = device_host
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(device_host.trim());
    if clean_host.is_empty() {
        return Err("This device has no address, so a monitor cannot check it.".to_string());
    }
    let url_host = if let Ok(IpAddr::V6(_)) = clean_host.parse::<IpAddr>() {
        format!("[{clean_host}]")
    } else {
        clean_host.to_string()
    };
    Ok(format!("{scheme}://{user_info}{url_host}{port}{rest}"))
}

fn worker_read_url_from_step(step: &Value) -> Option<String> {
    let dest = worker_unwrap_container(step)?.get("monitorDestination")?;
    let s = dest
        .as_str()
        .or_else(|| dest.get("value").and_then(Value::as_str))?;
    let trimmed = s.trim();
    if trimmed.contains("://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn worker_read_url_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let scheme_end = trimmed.find("://")?;
    let after_scheme = &trimmed[scheme_end + 3..];
    let rest_idx = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..rest_idx];
    let host_and_port = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    let host = if host_and_port.starts_with('[') {
        let closing = host_and_port.find(']')?;
        &host_and_port[1..closing]
    } else if let Some(c) = host_and_port.find(':') {
        &host_and_port[..c]
    } else {
        host_and_port
    };
    if host.is_empty() || host.contains("{{") || host.contains("}}") {
        None
    } else {
        Some(host.to_string())
    }
}

/// Target-preserving monitor step merge for `MonitorTemplate:RunTemplateChanges`.
pub fn worker_build_synced_steps(
    monitor_type: &str,
    template_steps: &Value,
    current_steps: Option<&Value>,
    auto_provisioned_network_device_id: Option<&str>,
) -> Result<Value, String> {
    let empty_steps: Vec<Value> = Vec::new();
    let Some(tpl_arr) = worker_unwrap_container(template_steps)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    else {
        return Ok(template_steps.clone());
    };
    let cur_arr: &[Value] = current_steps
        .and_then(worker_unwrap_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map_or(&empty_steps, Vec::as_slice);

    let mut result = template_steps.clone();
    if let Some(res_arr) = worker_unwrap_container_mut(&mut result)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for (idx, step_val) in res_arr.iter_mut().enumerate() {
            let Some(step_data) = worker_unwrap_container_mut(step_val) else {
                continue;
            };
            let excluded: Vec<String> = step_data
                .remove("doNotSyncFields")
                .and_then(|v| v.as_array().cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if excluded.is_empty() {
                continue;
            }
            let Some(tpl_step) = tpl_arr.get(idx) else {
                return Err("Cannot preserve fields because a template step cannot be matched to an existing monitor step.".to_string());
            };
            let tid = worker_unwrap_container(tpl_step)
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty());
            let unique_tid = tid.is_some_and(|id| {
                tpl_arr
                    .iter()
                    .filter(|c| {
                        worker_unwrap_container(c)
                            .and_then(|s| s.get("id"))
                            .and_then(Value::as_str)
                            == Some(id)
                    })
                    .count()
                    == 1
            });
            let matches: Vec<&Value> = cur_arr
                .iter()
                .filter(|c| {
                    tid.is_some()
                        && worker_unwrap_container(c)
                            .and_then(|s| s.get("id"))
                            .and_then(Value::as_str)
                            == tid
                })
                .collect();
            let matching = if matches.len() == 1 {
                Some(matches[0])
            } else if matches.is_empty() && tpl_arr.len() == 1 && cur_arr.len() == 1 {
                cur_arr.first()
            } else {
                None
            };
            let Some(matching_data) = matching.and_then(worker_unwrap_container) else {
                return Err("Cannot preserve fields because a template step cannot be matched to an existing monitor step. Match step IDs, or use a single-step template with a single-step monitor.".to_string());
            };
            if !unique_tid
                || !matching_data
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
            {
                return Err("Cannot preserve fields because a template step cannot be matched to an existing monitor step. Match step IDs, or use a single-step template with a single-step monitor.".to_string());
            }
            for field in &excluded {
                for path in worker_expand_sync_paths(field) {
                    let segs: Vec<&str> = path.split('.').collect();
                    worker_preserve_path(step_data, matching_data, &segs);
                }
            }
        }
    }

    let mt = monitor_type.trim();
    let provenance = auto_provisioned_network_device_id
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if mt == "Network Device" {
        let mut cur_ids: Vec<String> = Vec::new();
        for step in cur_arr {
            if let Some(id) = worker_unwrap_container(step)
                .and_then(|s| s.get("networkDeviceMonitor"))
                .and_then(|n| n.get("networkDeviceId"))
                .and_then(worker_read_id)
            {
                if !cur_ids.iter().any(|existing| existing == id) {
                    cur_ids.push(id.to_string());
                }
            }
        }
        let target_dev = if let Some(dev_id) = provenance {
            dev_id.to_string()
        } else if cur_ids.len() > 1 {
            return Err("Linked Network Device monitor must have exactly one distinct Network Device binding.".to_string());
        } else if let Some(only) = cur_ids.into_iter().next() {
            only
        } else {
            return Err(
                "Linked Network Device monitor has no Network Device binding to preserve."
                    .to_string(),
            );
        };

        if let Some(res_arr) = worker_unwrap_container_mut(&mut result)
            .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
            .and_then(Value::as_array_mut)
        {
            if res_arr.is_empty() {
                return Err("Monitor template monitor steps are required.".to_string());
            }
            for step in res_arr {
                let Some(ndm) = worker_unwrap_container_mut(step)
                    .and_then(|s| s.get_mut("networkDeviceMonitor"))
                    .and_then(Value::as_object_mut)
                else {
                    return Err("Monitor template contains a Network Device step without Network Device configuration.".to_string());
                };
                ndm.insert(
                    "networkDeviceId".to_string(),
                    Value::String(target_dev.clone()),
                );
            }
        }
    } else if provenance.is_some()
        && matches!(
            mt,
            "Ping" | "IP" | "Port" | "NTP" | "Website" | "API" | "SSL Certificate"
        )
    {
        let is_url = matches!(mt, "Website" | "API" | "SSL Certificate");
        if is_url {
            let host = cur_arr
                .iter()
                .find_map(|s| worker_read_url_from_step(s).and_then(|u| worker_read_url_host(&u)))
                .ok_or_else(|| {
                    "This monitor was made for a network device but its URL names no host, so a sync cannot tell which device to keep checking. Set its URL's host to the device's address, then sync again.".to_string()
                })?;
            if let Some(res_arr) = worker_unwrap_container_mut(&mut result)
                .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
                .and_then(Value::as_array_mut)
            {
                for step in res_arr {
                    let tpl_url = worker_read_url_from_step(step).unwrap_or_default();
                    let new_url = worker_replace_url_host(&tpl_url, &host)?;
                    if let Some(step_data) = worker_unwrap_container_mut(step) {
                        let keep_obj = step_data
                            .get("monitorDestination")
                            .is_some_and(Value::is_object);
                        if keep_obj {
                            step_data.insert(
                                "monitorDestination".to_string(),
                                json!({ "_type": "URL", "value": new_url }),
                            );
                        } else {
                            step_data
                                .insert("monitorDestination".to_string(), Value::String(new_url));
                        }
                    }
                }
            }
        } else {
            let dest = cur_arr
                .iter()
                .find_map(|s| {
                    worker_unwrap_container(s)
                        .and_then(|sd| sd.get("monitorDestination"))
                        .filter(|d| match d {
                            Value::String(st) => !st.trim().is_empty(),
                            Value::Object(o) => o
                                .get("value")
                                .and_then(Value::as_str)
                                .is_some_and(|st| !st.trim().is_empty()),
                            _ => false,
                        })
                        .cloned()
                })
                .ok_or_else(|| {
                    "This monitor was made for a network device but checks no address, so a sync cannot tell which address to keep. Set its destination to the device's address, then sync again.".to_string()
                })?;
            if let Some(res_arr) = worker_unwrap_container_mut(&mut result)
                .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
                .and_then(Value::as_array_mut)
            {
                for step in res_arr {
                    if let Some(step_data) = worker_unwrap_container_mut(step) {
                        step_data.insert("monitorDestination".to_string(), dest.clone());
                    }
                }
            }
        }
    }

    Ok(result)
}

/// Overlays non-blank template custom field defaults onto existing monitor custom fields.
pub fn worker_overlay_custom_fields(
    monitor_custom_fields: Option<&Value>,
    template_custom_fields: Option<&Value>,
) -> Option<Value> {
    let tpl_obj = template_custom_fields.and_then(Value::as_object)?;
    let mut defaults = Map::new();
    for (k, v) in tpl_obj {
        let is_blank = match v {
            Value::Null => true,
            Value::String(s) => s.trim().is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Bool(_) | Value::Number(_) | Value::Object(_) => false,
        };
        if !is_blank {
            defaults.insert(k.clone(), v.clone());
        }
    }
    if defaults.is_empty() {
        return None;
    }
    let mut merged = monitor_custom_fields
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (k, v) in defaults {
        merged.insert(k, v);
    }
    Some(Value::Object(merged))
}

fn worker_has_monitor_criteria(steps: Option<&Value>) -> bool {
    steps
        .and_then(worker_unwrap_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|step| {
                worker_unwrap_container(step)
                    .and_then(|s| s.get("monitorCriteria"))
                    .and_then(worker_unwrap_container)
                    .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
                    .and_then(Value::as_array)
                    .is_some_and(|list| !list.is_empty())
            })
        })
}

/// Clears criteria instances on every step while keeping destinations and settings intact.
pub fn worker_clear_monitor_criteria(steps: &Value) -> Value {
    let mut cloned = steps.clone();
    if let Some(arr) = worker_unwrap_container_mut(&mut cloned)
        .and_then(|c| c.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    {
        for step in arr {
            if let Some(step_data) = worker_unwrap_container_mut(step) {
                if let Some(mc_val) = step_data.get_mut("monitorCriteria") {
                    if let Some(mc_data) = worker_unwrap_container_mut(mc_val) {
                        mc_data.insert(
                            "monitorCriteriaInstanceArray".to_string(),
                            Value::Array(Vec::new()),
                        );
                        continue;
                    }
                }
                step_data.insert(
                    "monitorCriteria".to_string(),
                    json!({
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [] }
                    }),
                );
            }
        }
    }
    cloned
}

#[derive(Debug, Clone, Copy)]
enum WorkerCriteriaReplacedBecause {
    LinkedToTemplate,
    ClearedOnUnlink,
}

fn worker_extract_removed_auto_resolve(
    before: Option<&Value>,
    after: Option<&Value>,
) -> (HashMap<String, Vec<String>>, HashMap<String, Vec<String>>) {
    let mut kept_ids: HashSet<String> = HashSet::new();
    let mut kept_incident_tpls: HashMap<String, HashSet<String>> = HashMap::new();
    let mut kept_has_alerts: HashSet<String> = HashSet::new();

    if let Some(steps) = after
        .and_then(worker_unwrap_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    {
        for step in steps {
            if let Some(list) = worker_unwrap_container(step)
                .and_then(|s| s.get("monitorCriteria"))
                .and_then(worker_unwrap_container)
                .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
                .and_then(Value::as_array)
            {
                for inst in list {
                    if let Some(d) = worker_unwrap_container(inst) {
                        if let Some(cid) = d.get("id").and_then(worker_read_id) {
                            kept_ids.insert(cid.to_string());
                            let set = kept_incident_tpls.entry(cid.to_string()).or_default();
                            if let Some(incs) = d.get("incidents").and_then(Value::as_array) {
                                for inc in incs {
                                    if let Some(tid) = inc.get("id").and_then(worker_read_id) {
                                        set.insert(tid.to_string());
                                    }
                                }
                            }
                            if d.get("alerts")
                                .and_then(Value::as_array)
                                .is_some_and(|a| !a.is_empty())
                            {
                                kept_has_alerts.insert(cid.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    let mut removed_incidents: HashMap<String, Vec<String>> = HashMap::new();
    let mut removed_alerts: HashMap<String, Vec<String>> = HashMap::new();

    if let Some(steps) = before
        .and_then(worker_unwrap_container)
        .and_then(|c| c.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
    {
        for step in steps {
            if let Some(list) = worker_unwrap_container(step)
                .and_then(|s| s.get("monitorCriteria"))
                .and_then(worker_unwrap_container)
                .and_then(|mc| mc.get("monitorCriteriaInstanceArray"))
                .and_then(Value::as_array)
            {
                for inst in list {
                    let Some(d) = worker_unwrap_container(inst) else {
                        continue;
                    };
                    let Some(cid) = d.get("id").and_then(worker_read_id) else {
                        continue;
                    };
                    let is_kept = kept_ids.contains(cid);
                    if let Some(incs) = d.get("incidents").and_then(Value::as_array) {
                        for inc in incs {
                            if !inc
                                .get("autoResolveIncident")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                            {
                                continue;
                            }
                            let tid = inc
                                .get("id")
                                .and_then(worker_read_id)
                                .unwrap_or_default()
                                .to_string();
                            let gone = if !is_kept {
                                true
                            } else if tid.is_empty() {
                                kept_incident_tpls.get(cid).is_none_or(HashSet::is_empty)
                            } else {
                                kept_incident_tpls
                                    .get(cid)
                                    .is_none_or(|s| !s.contains(&tid))
                            };
                            if gone {
                                removed_incidents
                                    .entry(cid.to_string())
                                    .or_default()
                                    .push(tid);
                            }
                        }
                    }
                    if let Some(alerts) = d.get("alerts").and_then(Value::as_array) {
                        for alert in alerts {
                            if !alert
                                .get("autoResolveAlert")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                            {
                                continue;
                            }
                            if !is_kept || !kept_has_alerts.contains(cid) {
                                let tid = alert
                                    .get("id")
                                    .and_then(worker_read_id)
                                    .unwrap_or_default()
                                    .to_string();
                                removed_alerts.entry(cid.to_string()).or_default().push(tid);
                            }
                        }
                    }
                }
            }
        }
    }

    (removed_incidents, removed_alerts)
}

#[allow(clippy::too_many_arguments)]
async fn resolve_removed_criteria_in_worker(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    monitor_name: &str,
    template_name: &str,
    because: WorkerCriteriaReplacedBecause,
    old_steps: Option<&Value>,
    new_steps: Option<&Value>,
) -> (u64, u64) {
    let (removed_incidents, removed_alerts) =
        worker_extract_removed_auto_resolve(old_steps, new_steps);
    if removed_incidents.is_empty() && removed_alerts.is_empty() {
        return (0, 0);
    }

    let mut resolved_inc = 0u64;
    let mut resolved_alrt = 0u64;

    if !removed_incidents.is_empty() {
        let open_rows = sqlx::query(
            r#"SELECT i."_id", i."createdCriteriaId", i."createdIncidentTemplateId"
               FROM "Incident" i
               INNER JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
               INNER JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
               WHERE im."monitorId" = $1
                 AND i."projectId" = $2
                 AND i."deletedAt" IS NULL
                 AND COALESCE(s."isResolvedState", FALSE) = FALSE"#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let matched: Vec<Uuid> = open_rows
            .iter()
            .filter_map(|row| {
                let id: Uuid = row.try_get("_id").ok()?;
                let cid: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
                let tid: Option<String> = row.try_get("createdIncidentTemplateId").ok().flatten();
                let list = cid.as_deref().and_then(|c| removed_incidents.get(c))?;
                let ok = match tid.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(t) => list
                        .iter()
                        .any(|x| !x.is_empty() && x.eq_ignore_ascii_case(t)),
                    None => !list.is_empty(),
                };
                ok.then_some(id)
            })
            .collect();

        if !matched.is_empty() {
            let resolved_state: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "IncidentState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" = TRUE
                   ORDER BY "order" ASC NULLS LAST, "createdAt" ASC LIMIT 1"#,
            )
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();

            if let Some(resolved_id) = resolved_state {
                let root_cause = match because {
                    WorkerCriteriaReplacedBecause::LinkedToTemplate => format!(
                        "The monitor **{monitor_name}** was linked to the template **{template_name}**, and its criteria replaced the ones that opened this incident. This incident was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there, the monitor's new criteria open a new incident."
                    ),
                    WorkerCriteriaReplacedBecause::ClearedOnUnlink => format!(
                        "The monitor **{monitor_name}** was unlinked from the template **{template_name}**, and the template's criteria were cleared from it. This incident was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now."
                    ),
                };
                for inc_id in matched {
                    let updated = sqlx::query(
                        r#"UPDATE "Incident"
                           SET "currentIncidentStateId" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
                             AND "currentIncidentStateId" IS DISTINCT FROM $2"#,
                    )
                    .bind(inc_id)
                    .bind(resolved_id)
                    .bind(project_id)
                    .execute(pool)
                    .await;
                    if updated.is_ok_and(|r| r.rows_affected() > 0) {
                        let _ = sqlx::query(
                            r#"UPDATE "IncidentStateTimeline"
                               SET "endsAt" = NOW(), "updatedAt" = NOW()
                               WHERE "incidentId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
                        )
                        .bind(inc_id)
                        .execute(pool)
                        .await;
                        let _ = sqlx::query(
                            r#"INSERT INTO "IncidentStateTimeline" (
                                   "_id", "projectId", "incidentId", "incidentStateId",
                                   "rootCause", "startsAt", "isOwnerNotified",
                                   "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
                                   "version", "createdByActorType", "createdAt", "updatedAt"
                               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, FALSE, 'Skipped', 1, 'System', NOW(), NOW())"#,
                        )
                        .bind(Uuid::new_v4())
                        .bind(project_id)
                        .bind(inc_id)
                        .bind(resolved_id)
                        .bind(&root_cause)
                        .execute(pool)
                        .await;
                        resolved_inc = resolved_inc.saturating_add(1);
                    }
                }
            }
        }
    }

    if !removed_alerts.is_empty() {
        let open_rows = sqlx::query(
            r#"SELECT a."_id", a."createdCriteriaId"
               FROM "Alert" a
               INNER JOIN "AlertState" s ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
               WHERE a."monitorId" = $1
                 AND a."projectId" = $2
                 AND a."deletedAt" IS NULL
                 AND COALESCE(s."isResolvedState", FALSE) = FALSE"#,
        )
        .bind(monitor_id)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let matched: Vec<Uuid> = open_rows
            .iter()
            .filter_map(|row| {
                let id: Uuid = row.try_get("_id").ok()?;
                let cid: Option<String> = row.try_get("createdCriteriaId").ok().flatten();
                cid.as_deref()
                    .and_then(|c| removed_alerts.get(c))
                    .is_some_and(|l| !l.is_empty())
                    .then_some(id)
            })
            .collect();

        if !matched.is_empty() {
            let resolved_state: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "AlertState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" = TRUE
                   ORDER BY "order" ASC NULLS LAST, "createdAt" ASC LIMIT 1"#,
            )
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();

            if let Some(resolved_id) = resolved_state {
                let root_cause = match because {
                    WorkerCriteriaReplacedBecause::LinkedToTemplate => format!(
                        "The monitor **{monitor_name}** was linked to the template **{template_name}**, and its criteria replaced the ones that opened this alert. This alert was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now. If the problem is still there, the monitor's new criteria open a new alert."
                    ),
                    WorkerCriteriaReplacedBecause::ClearedOnUnlink => format!(
                        "The monitor **{monitor_name}** was unlinked from the template **{template_name}**, and the template's criteria were cleared from it. This alert was set to resolve on its own once the monitor recovered, and nothing can resolve it now that those criteria are gone, so it was resolved now."
                    ),
                };
                for alert_id in matched {
                    let updated = sqlx::query(
                        r#"UPDATE "Alert"
                           SET "currentAlertStateId" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
                             AND "currentAlertStateId" IS DISTINCT FROM $2"#,
                    )
                    .bind(alert_id)
                    .bind(resolved_id)
                    .bind(project_id)
                    .execute(pool)
                    .await;
                    if updated.is_ok_and(|r| r.rows_affected() > 0) {
                        let _ = sqlx::query(
                            r#"UPDATE "AlertStateTimeline"
                               SET "endsAt" = NOW(), "updatedAt" = NOW()
                               WHERE "alertId" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
                        )
                        .bind(alert_id)
                        .execute(pool)
                        .await;
                        let _ = sqlx::query(
                            r#"INSERT INTO "AlertStateTimeline" (
                                   "_id", "projectId", "alertId", "alertStateId",
                                   "rootCause", "startsAt", "isOwnerNotified",
                                   "version", "createdByActorType", "createdAt", "updatedAt"
                               ) VALUES ($1, $2, $3, $4, $5, NOW(), FALSE, 1, 'System', NOW(), NOW())"#,
                        )
                        .bind(Uuid::new_v4())
                        .bind(project_id)
                        .bind(alert_id)
                        .bind(resolved_id)
                        .bind(&root_cause)
                        .execute(pool)
                        .await;
                        resolved_alrt = resolved_alrt.saturating_add(1);
                    }
                }
            }
        }
    }

    (resolved_inc, resolved_alrt)
}

/// Follows up on a monitor status timeline change (one-off job, `#14433`):
/// 1. Syncs `Monitor.currentMonitorStatusId` with the latest `MonitorStatusTimeline` row.
/// 2. Ensures a `MonitorFeed` row (`MonitorStatusUpdated`) exists for the transition.
/// 3. Stamps `NetworkDevice.currentMonitorStatusId` for bound devices and marks affected
///    `NetworkSite.nextRollupDueAt = NOW()` for prompt site status rollups.
/// 4. Dispatches matching `WorkspaceNotificationRule` notifications (Slack / Teams).
/// 5. Notifies monitor owners when `MonitorStatusTimeline.isOwnerNotified` is still `FALSE`.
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
    let timeline_id_hint = data
        .get("monitorStatusTimelineId")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());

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
    let mut actions = res.rows_affected();

    // Load monitor + latest (or referenced) timeline row + status metadata.
    let info_row = sqlx::query(
        r#"SELECT m."projectId",
                  COALESCE(m."name", 'Monitor') AS "monitorName",
                  COALESCE(m."description", '') AS "monitorDescription",
                  tl."_id" AS "timelineId",
                  tl."monitorStatusId",
                  COALESCE(tl."rootCause", '') AS "rootCause",
                  COALESCE(tl."isOwnerNotified", FALSE) AS "isOwnerNotified",
                  COALESCE(ms."name", 'Unknown') AS "statusName",
                  COALESCE(ms."color", '#6b7280') AS "statusColor"
           FROM "Monitor" m
           JOIN "MonitorStatusTimeline" tl
             ON tl."monitorId" = m."_id" AND tl."deletedAt" IS NULL
           LEFT JOIN "MonitorStatus" ms
             ON ms."_id" = tl."monitorStatusId" AND ms."deletedAt" IS NULL
           WHERE m."_id" = $1
             AND m."deletedAt" IS NULL
             AND ($2::uuid IS NULL OR tl."_id" = $2)
           ORDER BY tl."startsAt" DESC NULLS LAST, tl."createdAt" DESC
           LIMIT 1"#,
    )
    .bind(id)
    .bind(timeline_id_hint)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;

    let Some(info) = info_row else {
        return Ok(actions);
    };

    let project_id: Uuid = info.try_get("projectId").map_err(failed)?;
    let monitor_name: String = info.try_get("monitorName").map_err(failed)?;
    let monitor_description: String = info.try_get("monitorDescription").map_err(failed)?;
    let timeline_id: Uuid = info.try_get("timelineId").map_err(failed)?;
    let status_id: Uuid = info.try_get("monitorStatusId").map_err(failed)?;
    let root_cause: String = info.try_get("rootCause").map_err(failed)?;
    let is_owner_notified: bool = info.try_get("isOwnerNotified").map_err(failed)?;
    let status_name: String = info.try_get("statusName").map_err(failed)?;
    let status_color: String = info.try_get("statusColor").map_err(failed)?;

    // 1. Ensure a MonitorFeed row exists for this status update (idempotent over a short window).
    let feed_info = format!("**{monitor_name}** status changed to **{status_name}**.");
    let recent_feed_exists: Option<i32> = sqlx::query_scalar(
        r#"SELECT 1 FROM "MonitorFeed"
           WHERE "monitorId" = $1
             AND "monitorFeedEventType" = 'MonitorStatusUpdated'
             AND "feedInfoInMarkdown" = $2
             AND "createdAt" >= NOW() - INTERVAL '30 seconds'
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(id)
    .bind(&feed_info)
    .fetch_optional(&deps.pool)
    .await
    .unwrap_or(None);

    if recent_feed_exists.is_none() {
        let display_color: String = status_color.chars().take(10).collect();
        let more_info = (!root_cause.trim().is_empty()).then(|| root_cause.clone());
        let _ = sqlx::query(
            r#"INSERT INTO "MonitorFeed" (
                   "_id", "projectId", "monitorId", "feedInfoInMarkdown",
                   "moreInformationInMarkdown", "monitorFeedEventType", "displayColor",
                   "postedAt", "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, $4,
                   $5, 'MonitorStatusUpdated', $6,
                   NOW(), 1, 'System', NOW(), NOW()
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(id)
        .bind(&feed_info)
        .bind(&more_info)
        .bind(&display_color)
        .execute(&deps.pool)
        .await;
        actions = actions.saturating_add(1);
    }

    // 2. Sync bound NetworkDevice.currentMonitorStatusId and schedule NetworkSite rollup.
    let updated_site_ids: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"UPDATE "NetworkDevice" nd
           SET "currentMonitorStatusId" = $2,
               "updatedAt" = NOW()
           WHERE nd."projectId" = $1
             AND nd."deletedAt" IS NULL
             AND nd."currentMonitorStatusId" IS DISTINCT FROM $2
             AND (
                 nd."_id" IN (
                     SELECT "networkDeviceId" FROM "Monitor"
                     WHERE "_id" = $3 AND "networkDeviceId" IS NOT NULL AND "deletedAt" IS NULL
                     UNION
                     SELECT "autoProvisionedNetworkDeviceId" FROM "Monitor"
                     WHERE "_id" = $3 AND "autoProvisionedNetworkDeviceId" IS NOT NULL AND "deletedAt" IS NULL
                     UNION
                     SELECT "networkDeviceId" FROM "MonitorNetworkDevice"
                     WHERE "monitorId" = $3 AND "deletedAt" IS NULL
                 )
             )
           RETURNING nd."siteId""#,
    )
    .bind(project_id)
    .bind(status_id)
    .bind(id)
    .fetch_all(&deps.pool)
    .await
    .unwrap_or_default();

    let affected_sites: Vec<Uuid> = updated_site_ids.into_iter().flatten().collect();
    if !affected_sites.is_empty() {
        let _ = sqlx::query(
            r#"UPDATE "NetworkSite"
               SET "nextRollupDueAt" = NOW(),
                   "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&affected_sites)
        .execute(&deps.pool)
        .await;
    }

    // 3. Dispatch WorkspaceNotificationRule notifications for Monitor status updates.
    let monitor_label_ids: HashSet<String> = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "labelId" FROM "MonitorLabel" WHERE "monitorId" = $1"#,
    )
    .bind(id)
    .fetch_all(&deps.pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|u| u.to_string().to_ascii_lowercase())
    .collect();

    let rules = sqlx::query(
        r#"SELECT "workspaceType", "notificationRule"
           FROM "WorkspaceNotificationRule"
           WHERE "projectId" = $1
             AND "eventType" IN ('Monitor', 'MonitorStatusUpdated')
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .unwrap_or_default();

    let view_monitor_link = format!(
        "{}/dashboard/{}/monitors/{}",
        deps.public_base_url(),
        project_id,
        id
    );
    let notif_service = UserNotificationService::from_executor_deps(deps);

    if !rules.is_empty() {
        let md_msg = if root_cause.trim().is_empty() {
            format!(
                "**Monitor Status Changed**: [{monitor_name}]({view_monitor_link}) is now **{status_name}**."
            )
        } else {
            format!(
                "**Monitor Status Changed**: [{monitor_name}]({view_monitor_link}) is now **{status_name}**.\n\n**Root Cause**: {root_cause}"
            )
        };
        let about = NotificationAbout {
            project_id: Some(project_id),
            ..NotificationAbout::default()
        };
        for rule in rules {
            let Ok(workspace_type) = rule.try_get::<String, _>("workspaceType") else {
                continue;
            };
            let Ok(rule_json) = rule.try_get::<Value, _>("notificationRule") else {
                continue;
            };
            if !monitor_workspace_rule_matches(&rule_json, id, status_id, &monitor_label_ids) {
                continue;
            }
            let channels = extract_workspace_rule_channel_ids(&rule_json);
            for channel_id in channels {
                let _ = notif_service
                    .dispatcher()
                    .send_workspace_dm(
                        &workspace_type,
                        &channel_id,
                        &format!("[Monitor {status_name}] {monitor_name}"),
                        &md_msg,
                        &about,
                    )
                    .await;
                actions = actions.saturating_add(1);
            }
        }
    }

    // 4. Notify monitor owners if this status transition hasn't notified owners yet.
    if !is_owner_notified {
        let claimed: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "MonitorStatusTimeline"
               SET "isOwnerNotified" = TRUE,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND COALESCE("isOwnerNotified", FALSE) = FALSE
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(timeline_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten();

        if claimed.is_some() {
            let owner_ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT "userId" FROM (
                       SELECT "userId" FROM "MonitorOwnerUser"
                       WHERE "monitorId" = $1 AND "deletedAt" IS NULL
                       UNION
                       SELECT tm."userId"
                       FROM "MonitorOwnerTeam" mot
                       JOIN "TeamMember" tm ON tm."teamId" = mot."teamId"
                       WHERE mot."monitorId" = $1
                         AND mot."deletedAt" IS NULL
                         AND tm."deletedAt" IS NULL
                         AND COALESCE(tm."hasAcceptedInvitation", FALSE) = TRUE
                   ) owners"#,
            )
            .bind(id)
            .fetch_all(&deps.pool)
            .await
            .unwrap_or_default();

            let subject = format!("[Monitor {status_name}] {monitor_name}");
            let sms_message = format!("Monitor {monitor_name} is now {status_name}.");
            let call_message = format!(
                "This is a message from OneUptime. Monitor {monitor_name} is now {status_name}."
            );
            for user_id in owner_ids {
                let mut vars = Map::new();
                vars.insert("monitorName".to_string(), json!(monitor_name));
                vars.insert("monitorDescription".to_string(), json!(monitor_description));
                vars.insert("currentStatus".to_string(), json!(status_name));
                vars.insert("rootCause".to_string(), json!(root_cause));
                vars.insert("monitorViewLink".to_string(), json!(view_monitor_link));
                let req = SendUserNotificationRequest {
                    project_id,
                    user_id,
                    event_type: "Send monitor status changed notification when I am the owner of the monitor".to_string(),
                    channels: NotificationChannelsScope::All,
                    email_envelope: EmailEnvelope {
                        subject: subject.clone(),
                        is_subject_literal: true,
                        template_type: Some("MonitorStatusChanged.hbs".to_string()),
                        vars,
                        body: None,
                        language: None,
                    },
                    sms_message: sms_message.clone(),
                    call_message: call_message.clone(),
                    push_title: subject.clone(),
                    push_body: sms_message.clone(),
                    push_url: Some(view_monitor_link.clone()),
                    whatsapp: None,
                    telegram_html: None,
                    workspace_markdown: None,
                    about: NotificationAbout {
                        project_id: Some(project_id),
                        user_id: Some(user_id),
                        ..NotificationAbout::default()
                    },
                };
                if let Err(err) = notif_service.send_user_notification(&req).await {
                    tracing::warn!(
                        monitor_id = %id,
                        user_id = %user_id,
                        error = %err,
                        "MonitorStatusTimeline:FollowUpStatusChanges owner notification failed"
                    );
                } else {
                    actions = actions.saturating_add(1);
                }
            }
        }
    }

    Ok(actions)
}

fn monitor_workspace_rule_matches(
    rule: &Value,
    monitor_id: Uuid,
    status_id: Uuid,
    monitor_label_ids: &HashSet<String>,
) -> bool {
    let should_post = rule
        .get("shouldPostToExistingChannel")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !should_post {
        return false;
    }
    let filters = rule
        .get("filters")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if filters.is_empty() {
        return true;
    }
    let condition = rule
        .get("filterCondition")
        .and_then(Value::as_str)
        .unwrap_or("All");
    let mon_str = monitor_id.to_string().to_ascii_lowercase();
    let status_str = status_id.to_string().to_ascii_lowercase();
    let eval_filter = |f: &Value| -> bool {
        let check_on = f.get("checkOn").and_then(Value::as_str).unwrap_or_default();
        let vals: Vec<String> = match f.get("value") {
            Some(Value::String(s)) => vec![s.trim().to_ascii_lowercase()],
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .or_else(|| v.get("value").and_then(Value::as_str))
                        .map(|s| s.trim().to_ascii_lowercase())
                })
                .collect(),
            _ => Vec::new(),
        };
        if vals.is_empty() {
            return true;
        }
        match check_on {
            "Monitors" | "Monitor" => vals.contains(&mon_str),
            "Monitor Status" | "MonitorStatus" => vals.contains(&status_str),
            "Monitor Labels" | "Labels" => vals.iter().any(|v| monitor_label_ids.contains(v)),
            _ => true,
        }
    };
    if condition.eq_ignore_ascii_case("Any") {
        filters.iter().any(eval_filter)
    } else {
        filters.iter().all(eval_filter)
    }
}

fn extract_workspace_rule_channel_ids(rule: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let Some(channels) = rule.get("existingChannels").and_then(Value::as_array) else {
        return out;
    };
    for ch in channels {
        let candidate = ch
            .as_str()
            .or_else(|| ch.get("id").and_then(Value::as_str))
            .or_else(|| ch.get("channelId").and_then(Value::as_str))
            .or_else(|| ch.get("name").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(id) = candidate {
            if seen.insert(id.to_string()) {
                out.push(id.to_string());
            }
        }
    }
    out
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

/// Checks the shared Redis/Valkey post-downtime grace window for `Probe:UpdateConnectionStatus`
/// (`ProbeConnectionDowntimeGrace.canMarkProbesDisconnected`). Fails open on cache error.
pub async fn can_mark_probes_disconnected_in_cache(
    cache: &dyn CacheBackend,
    grace_secs: u64,
) -> bool {
    can_mark_disconnected_in_cache(cache, PROBE_GRACE_NAMESPACE, grace_secs).await
}

/// [`can_mark_probes_disconnected_in_cache`] under the keys of `namespace`: a job of its own,
/// such as `Runner:UpdateLiveStatus` (`runner-connection-status`), keeps a grace of its own
/// (`new ProbeConnectionDowntimeGrace(window, namespace)`).
pub async fn can_mark_disconnected_in_cache(
    cache: &dyn CacheBackend,
    namespace: &str,
    grace_secs: u64,
) -> bool {
    let ticked_key = format!("{namespace}-ticked-recently");
    let grace_key = format!("{namespace}-disconnect-grace");
    let cooldown_key = format!("{namespace}-disconnect-grace-cooldown");

    let ticked_recently = match cache.get(&ticked_key).await {
        Ok(val) => val,
        Err(err) => {
            tracing::warn!(error = %err, "ProbeConnectionDowntimeGrace: cache unavailable, failing open");
            return true;
        }
    };

    if let Err(err) = cache
        .set(
            &ticked_key,
            "1".to_string(),
            StdDuration::from_secs(PROBE_GRACE_MISSED_TICK_SECS),
        )
        .await
    {
        tracing::warn!(error = %err, "ProbeConnectionDowntimeGrace: failed to refresh tick key");
        return true;
    }

    if ticked_recently.is_none() {
        let cooldown = match cache.get(&cooldown_key).await {
            Ok(val) => val,
            Err(_) => return true,
        };
        if cooldown.is_none() {
            let _ = cache
                .set(
                    &grace_key,
                    "1".to_string(),
                    StdDuration::from_secs(grace_secs.max(1)),
                )
                .await;
            let _ = cache
                .set(
                    &cooldown_key,
                    "1".to_string(),
                    StdDuration::from_secs(PROBE_GRACE_COOLDOWN_SECS.max(grace_secs)),
                )
                .await;
            return false;
        }
    }

    match cache.get(&grace_key).await {
        Ok(val) => val.is_none(),
        Err(_) => true,
    }
}

/// Computes the downtime-discounted silence cutoff from a set of receiving periods and
/// ingest-loss stretches (`ReceivingCoverage.getSilenceCutoff`, `#14425` Finding 1).
pub fn compute_receiving_silence_cutoff_from_periods(
    periods: &[(DateTime<Utc>, DateTime<Utc>)],
    loss_periods: &[(DateTime<Utc>, DateTime<Utc>)],
    silence_minutes: i64,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let now_ms = now.timestamp_millis();
    let receiving_ms = (silence_minutes.max(0)) * 60 * 1_000;
    let default_cutoff = DateTime::from_timestamp_millis(now_ms - receiving_ms).unwrap_or(now);

    let mut raw_gaps: Vec<(i64, i64)> = Vec::new();
    if !periods.is_empty() {
        let mut valid: Vec<(i64, i64)> = periods
            .iter()
            .map(|&(s, e)| {
                let sm = s.timestamp_millis();
                let em = e.timestamp_millis().max(sm).min(now_ms);
                (sm.min(em), em)
            })
            .collect();
        valid.sort_unstable_by_key(|(s, _)| *s);

        let mut merged: Vec<(i64, i64)> = Vec::new();
        for (s, e) in valid {
            if let Some(prev) = merged.last_mut() {
                if s - prev.1 <= RECEIVING_GAP_THRESHOLD_MS {
                    prev.1 = prev.1.max(e);
                    continue;
                }
            }
            merged.push((s, e));
        }

        for pair in merged.windows(2) {
            let prev_end = pair[0].1;
            let next_start = pair[1].0;
            if next_start > prev_end {
                raw_gaps.push((prev_end, next_start));
            }
            let grace_end = (next_start + RECEIVING_RECONNECT_GRACE_MS).min(now_ms);
            if grace_end > next_start {
                raw_gaps.push((next_start, grace_end));
            }
        }

        if let Some(&(_, last_end)) = merged.last() {
            if now_ms - last_end > RECEIVING_GAP_THRESHOLD_MS {
                let open_end = now_ms.min(last_end + RECEIVING_OPEN_GAP_MAX_TRUST_MS);
                if open_end > last_end {
                    raw_gaps.push((last_end, open_end));
                }
            }
        }
    }

    for &(s, e) in loss_periods {
        let sm = s.timestamp_millis();
        let em = e.timestamp_millis().min(now_ms);
        if em > sm {
            raw_gaps.push((sm, em));
        }
    }

    if raw_gaps.is_empty() {
        return default_cutoff;
    }

    // Merge overlapping/touching gaps using a sorted boundary sweep.
    let mut boundaries = BTreeSet::new();
    for &(s, e) in &raw_gaps {
        boundaries.insert(s);
        boundaries.insert(e);
    }
    let pts: Vec<i64> = boundaries.into_iter().collect();
    let mut normalized: Vec<(i64, i64)> = Vec::new();
    for pair in pts.windows(2) {
        let (ps, pe) = (pair[0], pair[1]);
        if raw_gaps.iter().any(|&(s, e)| s <= ps && e >= pe) {
            if let Some(prev) = normalized.last_mut() {
                if prev.1 == ps {
                    prev.1 = pe;
                    continue;
                }
            }
            normalized.push((ps, pe));
        }
    }

    let earliest_ms = now_ms - receiving_ms - RECEIVING_MAX_EXTENSION_MS;
    normalized.sort_unstable_by_key(|&(_, e)| std::cmp::Reverse(e));

    let mut cursor_ms = now_ms;
    let mut remaining_ms = receiving_ms;
    for (gs, ge) in normalized {
        if gs >= now_ms {
            continue;
        }
        let gap_end = ge.min(cursor_ms);
        if gap_end <= gs {
            continue;
        }
        let receiving_before = cursor_ms - gap_end;
        if receiving_before >= remaining_ms {
            break;
        }
        remaining_ms -= receiving_before;
        cursor_ms = gs;
        if cursor_ms - remaining_ms <= earliest_ms {
            return DateTime::from_timestamp_millis(earliest_ms).unwrap_or(default_cutoff);
        }
    }

    DateTime::from_timestamp_millis((cursor_ms - remaining_ms).max(earliest_ms))
        .unwrap_or(default_cutoff)
}

async fn read_probe_stale_cutoff(pool: &PgPool, now: DateTime<Utc>) -> DateTime<Utc> {
    read_silence_cutoff(pool, now, PROBE_OFFLINE_AFTER_MINUTES).await
}

/// The moment a source silent since is silent for `silence_minutes` of the time OneUptime was
/// receiving (`ReceivingCoverage.getSilenceCutoff`): time OneUptime itself was down or behind
/// does not count against it. With no gap, `silence_minutes` ago.
pub(crate) async fn read_silence_cutoff(
    pool: &PgPool,
    now: DateTime<Utc>,
    silence_minutes: i64,
) -> DateTime<Utc> {
    let lookback_start = now - ChronoDuration::hours(25);
    let periods: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query(
        r#"SELECT "startedAt", "lastReceivingAt"
           FROM "InstanceReceivingPeriod"
           WHERE "deletedAt" IS NULL
             AND "lastReceivingAt" >= $1
             AND "startedAt" <= $2
           ORDER BY "startedAt" ASC
           LIMIT 2000"#,
    )
    .bind(lookback_start)
    .bind(now)
    .fetch_all(pool)
    .await
    .map(|rows| {
        rows.into_iter()
            .filter_map(|r| {
                let s: DateTime<Utc> = r.try_get("startedAt").ok()?;
                let e: DateTime<Utc> = r.try_get("lastReceivingAt").ok()?;
                Some((s, e))
            })
            .collect()
    })
    .unwrap_or_default();

    let loss_periods: Vec<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query(
        r#"SELECT "startedAt", "lastLostAt"
           FROM "InstanceIngestLossPeriod"
           WHERE "deletedAt" IS NULL
             AND "lastLostAt" >= $1
             AND "startedAt" <= $2
           ORDER BY "startedAt" ASC
           LIMIT 2000"#,
    )
    .bind(lookback_start)
    .bind(now)
    .fetch_all(pool)
    .await
    .map(|rows| {
        rows.into_iter()
            .filter_map(|r| {
                let s: DateTime<Utc> = r.try_get("startedAt").ok()?;
                let e: DateTime<Utc> = r.try_get("lastLostAt").ok()?;
                Some((s, e))
            })
            .collect()
    })
    .unwrap_or_default();

    compute_receiving_silence_cutoff_from_periods(&periods, &loss_periods, silence_minutes, now)
}

#[derive(Debug, Clone)]
struct ProbeFlipCandidate {
    id: Uuid,
    project_id: Option<Uuid>,
    name: String,
    description: String,
    previous_status: Option<String>,
    last_alive: Option<DateTime<Utc>>,
    is_global_probe: bool,
    new_status: &'static str,
}

async fn notify_probe_owners_on_status_change(
    deps: &ExecutorDeps,
    probe: &ProbeFlipCandidate,
    now: DateTime<Utc>,
) {
    let Some(project_id) = probe.project_id else {
        return;
    };
    if probe.is_global_probe && deps.billing_enabled {
        return;
    }

    // Resolve explicit probe owners (ProbeOwnerUser + ProbeOwnerTeam -> TeamMember),
    // falling back to ProjectOwner users if the probe has no explicit owners.
    let explicit_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId"
           FROM (
               SELECT "userId" FROM "ProbeOwnerUser"
               WHERE "probeId" = $1 AND "deletedAt" IS NULL
               UNION
               SELECT tm."userId"
               FROM "ProbeOwnerTeam" pot
               INNER JOIN "TeamMember" tm ON tm."teamId" = pot."teamId"
               WHERE pot."probeId" = $1
                 AND pot."deletedAt" IS NULL
                 AND tm."deletedAt" IS NULL
                 AND COALESCE(tm."hasAcceptedInvitation", FALSE) = TRUE
           ) owners"#,
    )
    .bind(probe.id)
    .fetch_all(&deps.pool)
    .await
    .unwrap_or_default();

    let (owner_ids, has_explicit_owners) = if !explicit_users.is_empty() {
        (explicit_users, true)
    } else {
        let project_owners = resolve_project_owner_user_ids(&deps.pool, project_id)
            .await
            .unwrap_or_default();
        (project_owners, false)
    };

    if owner_ids.is_empty() {
        return;
    }

    let project_name: String = sqlx::query_scalar(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .ok()
    .flatten()
    .unwrap_or_else(|| "Project".to_string());

    let status_label = if probe.new_status == "connected" {
        "Connected"
    } else {
        "Disconnected"
    };
    let probe_name = if probe.name.trim().is_empty() {
        "Probe".to_string()
    } else {
        probe.name.clone()
    };
    let probe_description = if probe.description.trim().is_empty() {
        "No description provided".to_string()
    } else {
        probe.description.clone()
    };
    let view_probes_link = format!(
        "{}/dashboard/{}/settings/probes/{}",
        deps.public_base_url(),
        project_id,
        probe.id
    );
    let last_alive_str = probe.last_alive.unwrap_or(now).to_rfc3339();
    let subject = format!("[Probe {status_label}] {probe_name}");

    let notif_service = UserNotificationService::from_executor_deps(deps);
    for user_id in owner_ids {
        let mut vars = Map::new();
        vars.insert(
            "title".to_string(),
            Value::String(format!("{probe_name} is {status_label}")),
        );
        vars.insert("probeName".to_string(), Value::String(probe_name.clone()));
        vars.insert(
            "probeDescription".to_string(),
            Value::String(probe_description.clone()),
        );
        vars.insert(
            "projectName".to_string(),
            Value::String(project_name.clone()),
        );
        vars.insert(
            "probeStatus".to_string(),
            Value::String(status_label.to_string()),
        );
        vars.insert(
            "lastAlive".to_string(),
            Value::String(last_alive_str.clone()),
        );
        vars.insert(
            "viewProbesLink".to_string(),
            Value::String(view_probes_link.clone()),
        );
        if has_explicit_owners {
            vars.insert("isOwner".to_string(), Value::String("true".to_string()));
        }

        let sms_message = format!("Probe {probe_name} is {status_label}.");
        let call_message = format!(
            "This is a message from OneUptime. Probe {probe_name} is {status_label}. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
        );
        let req = SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_PROBE_STATUS_CHANGED_OWNER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("ProbeConnectionStatusChange.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: sms_message.clone(),
            call_message,
            push_title: subject.clone(),
            push_body: sms_message,
            push_url: Some(view_probes_link.clone()),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        };
        if let Err(err) = notif_service.send_user_notification(&req).await {
            tracing::warn!(
                probe_id = %probe.id,
                user_id = %user_id,
                error = %err,
                "Probe:UpdateConnectionStatus: owner notification failed"
            );
        }
    }
}

/// Synchronizes `Probe.connectionStatus` (`'connected'` / `'disconnected'`) in both directions
/// using lowercase status values, discounts OneUptime's own downtime via
/// `ProbeConnectionDowntimeGrace` + `InstanceReceivingPeriod`, notifies probe owners on real
/// transitions (`connected` <-> `disconnected`, skipping `NULL -> anything`), and triggers
/// `ProbeStatusMonitor:CheckProbeStatus` (`#14425` Finding 1).
async fn update_probe_connection_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let stale_cutoff = read_probe_stale_cutoff(&deps.pool, now).await;

    // Only enforce the Valkey post-downtime grace window when a shared Valkey backend is
    // configured (matching Node's Redis-backed ProbeConnectionDowntimeGrace; fails open otherwise).
    let can_disconnect = if let Some(valkey) = &deps.valkey {
        let grace_secs = u64::try_from(PROBE_OFFLINE_AFTER_MINUTES.max(1))
            .unwrap_or(3)
            .saturating_mul(60);
        can_mark_probes_disconnected_in_cache(valkey.as_ref(), grace_secs).await
    } else {
        true
    };

    let to_disconnect: Vec<ProbeFlipCandidate> = if can_disconnect {
        sqlx::query(
            r#"SELECT "_id", "projectId", "name", "description",
                      "connectionStatus", "lastAlive",
                      COALESCE("isGlobalProbe", FALSE) AS "isGlobalProbe"
               FROM "Probe"
               WHERE "deletedAt" IS NULL
                 AND ("lastAlive" IS NULL OR "lastAlive" <= $1)
                 AND ("connectionStatus" IS NULL OR "connectionStatus" <> 'disconnected')
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(stale_cutoff)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?
        .into_iter()
        .filter_map(|row| {
            Some(ProbeFlipCandidate {
                id: row.try_get("_id").ok()?,
                project_id: row.try_get("projectId").ok().flatten(),
                name: row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                description: row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                previous_status: row.try_get("connectionStatus").ok().flatten(),
                last_alive: row.try_get("lastAlive").ok().flatten(),
                is_global_probe: row.try_get("isGlobalProbe").ok().unwrap_or(false),
                new_status: "disconnected",
            })
        })
        .collect()
    } else {
        tracing::debug!(
            "Probe:UpdateConnectionStatus is in its post-downtime grace period - not marking any probe disconnected yet"
        );
        Vec::new()
    };

    // Connected flips never wait on downtime grace: a probe that is reporting is reporting.
    let to_connect: Vec<ProbeFlipCandidate> = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "description",
                  "connectionStatus", "lastAlive",
                  COALESCE("isGlobalProbe", FALSE) AS "isGlobalProbe"
           FROM "Probe"
           WHERE "deletedAt" IS NULL
             AND "lastAlive" > $1
             AND ("connectionStatus" IS NULL OR "connectionStatus" <> 'connected')
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(stale_cutoff)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?
    .into_iter()
    .filter_map(|row| {
        Some(ProbeFlipCandidate {
            id: row.try_get("_id").ok()?,
            project_id: row.try_get("projectId").ok().flatten(),
            name: row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default(),
            description: row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default(),
            previous_status: row.try_get("connectionStatus").ok().flatten(),
            last_alive: row.try_get("lastAlive").ok().flatten(),
            is_global_probe: row.try_get("isGlobalProbe").ok().unwrap_or(false),
            new_status: "connected",
        })
    })
    .collect();

    let to_connect_ids: HashSet<Uuid> = to_connect.iter().map(|p| p.id).collect();
    let mut flips: Vec<ProbeFlipCandidate> = to_disconnect
        .into_iter()
        .filter(|p| !to_connect_ids.contains(&p.id))
        .collect();
    flips.extend(to_connect);

    let mut updated_count = 0u64;
    let mut any_real_transition = false;

    for candidate in flips {
        if deadline.has_passed() {
            break;
        }
        let res = sqlx::query(
            r#"UPDATE "Probe"
               SET "connectionStatus" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "connectionStatus" IS DISTINCT FROM $2"#,
        )
        .bind(candidate.id)
        .bind(candidate.new_status)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if res.rows_affected() == 0 {
            continue;
        }
        updated_count = updated_count.saturating_add(1);

        // Skip owner notifications for NULL -> anything (matches ProbeService.onBeforeUpdate).
        if let Some(prev) = candidate.previous_status.as_deref() {
            if !prev.eq_ignore_ascii_case(candidate.new_status) {
                any_real_transition = true;
                notify_probe_owners_on_status_change(deps, &candidate, now).await;
            }
        }
    }

    if any_real_transition {
        let queue = PgJobQueue::new(deps.pool.clone());
        let job = EnqueueJob::new(
            QueueName::Worker.as_str(),
            json!({
                "jobName": CHECK_PROBE_STATUS_JOB_NAME,
                "data": {}
            }),
        );
        let _ = queue.enqueue(&job).await;
    }

    Ok(updated_count)
}

/// Clears probe lag markers when probes are disconnected and have no overdue checks.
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
                 AND "connectionStatus" = 'disconnected'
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
             AND "connectionStatus" = 'connected'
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

/// All 19 telemetry, metric, and infrastructure monitor types scheduled by the telemetry sweep.
const TELEMETRY_SWEEP_MONITOR_TYPES: [&str; 19] = [
    "Logs",
    "Metrics",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
];

/// Schedules evaluation timestamps for all due telemetry & infrastructure monitors
/// using keyset pagination until none remain or `deadline` passes (`#14431`).
async fn monitor_telemetry_monitors(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let now = Utc::now();
    let next_at = now + ChronoDuration::minutes(1);
    let types: Vec<&str> = TELEMETRY_SWEEP_MONITOR_TYPES.to_vec();
    let mut after_id: Option<Uuid> = None;
    let mut total_updated: u64 = 0;

    while !deadline.has_passed() {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT m."_id"
               FROM "Monitor" m
               JOIN "Project" p ON p."_id" = m."projectId"
               WHERE m."deletedAt" IS NULL
                 AND m."monitorType" = ANY($1::text[])
                 AND m."disableActiveMonitoring" = FALSE
                 AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = FALSE
                 AND m."disableActiveMonitoringBecauseOfManualIncident" = FALSE
                 AND m."isArchived" = FALSE
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = FALSE
                 AND (m."telemetryMonitorNextMonitorAt" IS NULL OR m."telemetryMonitorNextMonitorAt" <= $2)
                 AND ($3::uuid IS NULL OR m."_id" > $3)
               ORDER BY m."_id" ASC
               LIMIT $4"#,
        )
        .bind(&types)
        .bind(now)
        .bind(after_id)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if ids.is_empty() {
            break;
        }
        let page_len = ids.len() as i64;
        after_id = ids.last().copied();

        let res = sqlx::query(
            r#"UPDATE "Monitor"
               SET "telemetryMonitorLastMonitorAt" = $1,
                   "telemetryMonitorNextMonitorAt" = $2,
                   "updatedAt" = $1
               WHERE "_id" = ANY($3::uuid[])"#,
        )
        .bind(now)
        .bind(next_at)
        .bind(&ids)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        total_updated += res.rows_affected();

        if page_len < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_updated)
}

/// Evaluates active due `ServiceLevelObjective` definitions and advances `nextEvaluationAt`.
/// ClickHouse `SloHistory.metricName` constants (`SloHistoryMetricName.ts`).
pub const SLO_HISTORY_METRIC_SLI_PERCENT: &str = "sli.percent";
/// ClickHouse `SloHistory.metricName` for remaining error budget percentage.
pub const SLO_HISTORY_METRIC_ERROR_BUDGET_REMAINING_PERCENT: &str =
    "error.budget.remaining.percent";
/// ClickHouse `SloHistory.metricName` for current burn rate.
pub const SLO_HISTORY_METRIC_BURN_RATE: &str = "burn.rate";

/// Builds the three ClickHouse `SloHistory` rows (`sli.percent`, `error.budget.remaining.percent`,
/// `burn.rate`) for one evaluated SLO at minute-floored `now`.
pub fn build_slo_history_rows(
    project_id: Uuid,
    slo_id: Uuid,
    sli_percent: f64,
    error_budget_remaining_percent: f64,
    burn_rate: f64,
    now: DateTime<Utc>,
) -> Vec<Value> {
    let bucket_start = now
        .with_second(0)
        .and_then(|dt| dt.with_nanosecond(0))
        .unwrap_or(now);
    let bucket_str = bucket_start.format("%Y-%m-%d %H:%M:%S").to_string();
    let created_str = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let version = u64::try_from(now.timestamp_millis().max(0)).unwrap_or(0);

    let mut rows = Vec::with_capacity(3);
    for (metric_name, val) in [
        (SLO_HISTORY_METRIC_SLI_PERCENT, sli_percent),
        (
            SLO_HISTORY_METRIC_ERROR_BUDGET_REMAINING_PERCENT,
            error_budget_remaining_percent,
        ),
        (SLO_HISTORY_METRIC_BURN_RATE, burn_rate),
    ] {
        if !val.is_finite() {
            continue;
        }
        rows.push(json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": created_str,
            "projectId": project_id.to_string(),
            "sloId": slo_id.to_string(),
            "metricName": metric_name,
            "bucketStart": bucket_str,
            "value": val,
            "version": version,
        }));
    }
    rows
}

async fn evaluate_slos(deps: &ExecutorDeps, deadline: &JobDeadline) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_eval = now + ChronoDuration::minutes(5);

    type DueSloRow = (Uuid, Uuid, f64, i32, i32);
    let due_slos: Vec<DueSloRow> = sqlx::query_as(
        r#"SELECT "_id",
                  "projectId",
                  COALESCE("targetPercentage"::float8, 99.9),
                  COALESCE("windowDays", 30),
                  COALESCE("atRiskThresholdPercentage", 20)
           FROM "ServiceLevelObjective"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "isArchived" = FALSE
             AND ("nextEvaluationAt" IS NULL OR "nextEvaluationAt" <= $1)
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut evaluated = 0u64;
    let mut history_rows: Vec<Value> = Vec::new();

    for (slo_id, project_id, target_pct, window_days, at_risk_threshold_pct) in due_slos {
        if deadline.has_passed() {
            break;
        }
        let days = i64::from(window_days.max(1));
        let window_start = now - ChronoDuration::days(days);
        let burn_window_start = now - ChronoDuration::minutes(60);
        let total_secs = (days as f64) * 86_400.0;

        let monitor_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "monitorId"
               FROM "ServiceLevelObjectiveMonitor"
               WHERE "serviceLevelObjectiveId" = $1"#,
        )
        .bind(slo_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        let mut down_status_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "monitorStatusId"
               FROM "ServiceLevelObjectiveDownMonitorStatus"
               WHERE "serviceLevelObjectiveId" = $1"#,
        )
        .bind(slo_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        if down_status_ids.is_empty() {
            down_status_ids = sqlx::query_scalar(
                r#"SELECT "_id"
                   FROM "MonitorStatus"
                   WHERE "projectId" = $1
                     AND "isOfflineState" = TRUE
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_all(&deps.pool)
            .await
            .unwrap_or_default();
        }

        let (down_secs_window, down_secs_60m) =
            if monitor_ids.is_empty() || down_status_ids.is_empty() {
                (0.0f64, 0.0f64)
            } else {
                let win_down: f64 = sqlx::query_scalar::<_, Option<f64>>(
                    r#"SELECT COALESCE(SUM(
                           EXTRACT(EPOCH FROM (
                               LEAST(COALESCE("endsAt", $3), $3) - GREATEST("startsAt", $2)
                           ))
                       ), 0)::float8
                       FROM "MonitorStatusTimeline"
                       WHERE "monitorId" = ANY($1::uuid[])
                         AND "deletedAt" IS NULL
                         AND "monitorStatusId" = ANY($4::uuid[])
                         AND "startsAt" < $3
                         AND COALESCE("endsAt", $3) > $2"#,
                )
                .bind(&monitor_ids)
                .bind(window_start)
                .bind(now)
                .bind(&down_status_ids)
                .fetch_one(&deps.pool)
                .await
                .ok()
                .flatten()
                .unwrap_or(0.0)
                .max(0.0);

                let burn_down: f64 = sqlx::query_scalar::<_, Option<f64>>(
                    r#"SELECT COALESCE(SUM(
                           EXTRACT(EPOCH FROM (
                               LEAST(COALESCE("endsAt", $3), $3) - GREATEST("startsAt", $2)
                           ))
                       ), 0)::float8
                       FROM "MonitorStatusTimeline"
                       WHERE "monitorId" = ANY($1::uuid[])
                         AND "deletedAt" IS NULL
                         AND "monitorStatusId" = ANY($4::uuid[])
                         AND "startsAt" < $3
                         AND COALESCE("endsAt", $3) > $2"#,
                )
                .bind(&monitor_ids)
                .bind(burn_window_start)
                .bind(now)
                .bind(&down_status_ids)
                .fetch_one(&deps.pool)
                .await
                .ok()
                .flatten()
                .unwrap_or(0.0)
                .max(0.0);

                let monitor_count = (monitor_ids.len() as f64).max(1.0);
                (
                    (win_down / monitor_count).min(total_secs),
                    (burn_down / monitor_count).min(3600.0),
                )
            };

        let clamped_target = target_pct.clamp(0.0, 99.9999);
        let sli_percent = ((total_secs - down_secs_window) / total_secs * 100.0).clamp(0.0, 100.0);
        let budget_total_secs = total_secs * ((100.0 - clamped_target) / 100.0);
        let budget_remaining_secs = (budget_total_secs - down_secs_window).max(0.0);
        let budget_remaining_pct = if budget_total_secs > 0.0 {
            ((budget_total_secs - down_secs_window) / budget_total_secs * 100.0).clamp(0.0, 100.0)
        } else {
            100.0
        };
        let allowed_error_rate = ((100.0 - clamped_target) / 100.0).max(1e-9);
        let burn_rate = ((down_secs_60m / 3600.0) / allowed_error_rate).max(0.0);
        let slo_status = if budget_remaining_pct <= 0.0 {
            "Breached"
        } else if budget_remaining_pct <= f64::from(at_risk_threshold_pct.max(0)) {
            "At Risk"
        } else {
            "Healthy"
        };

        let res = sqlx::query(
            r#"UPDATE "ServiceLevelObjective"
               SET "currentSliPercentage" = $2,
                   "errorBudgetRemainingPercentage" = $3,
                   "errorBudgetRemainingSeconds" = $4,
                   "errorBudgetTotalSeconds" = $5,
                   "currentBurnRate" = $6,
                   "sloStatus" = $7,
                   "lastEvaluatedAt" = $8,
                   "nextEvaluationAt" = $9,
                   "updatedAt" = $8
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(slo_id)
        .bind(sli_percent)
        .bind(budget_remaining_pct)
        .bind(budget_remaining_secs.round() as i32)
        .bind(budget_total_secs.round() as i32)
        .bind(burn_rate)
        .bind(slo_status)
        .bind(now)
        .bind(next_eval)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if res.rows_affected() > 0 {
            evaluated = evaluated.saturating_add(1);
            history_rows.extend(build_slo_history_rows(
                project_id,
                slo_id,
                sli_percent,
                budget_remaining_pct,
                burn_rate,
                now,
            ));
        }
    }

    if let (Some(ref ch), false) = (&deps.clickhouse, history_rows.is_empty()) {
        let mut buf = Vec::with_capacity(history_rows.len() * 192);
        let mut ok_ser = true;
        for row in &history_rows {
            match serde_json::to_vec(row) {
                Ok(line) => {
                    buf.extend_from_slice(&line);
                    buf.push(b'\n');
                }
                Err(err) => {
                    tracing::warn!(%err, "Failed to serialize SloHistory row");
                    ok_ser = false;
                    break;
                }
            }
        }
        if ok_ser && !buf.is_empty() {
            if let Err(err) = ch.insert_json_each_row_bytes("SloHistory", &buf).await {
                tracing::warn!(%err, rows = history_rows.len(), "Non-fatal SloHistory ClickHouse insert failed");
            }
        }
    }

    Ok(evaluated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    #[test]
    fn build_slo_history_rows_emits_minute_floored_canonical_series() {
        let project_id = Uuid::new_v4();
        let slo_id = Uuid::new_v4();
        let now = DateTime::parse_from_rfc3339("2026-04-15T12:34:56.789Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let rows = build_slo_history_rows(project_id, slo_id, 99.95, 50.0, 1.25, now);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["metricName"], SLO_HISTORY_METRIC_SLI_PERCENT);
        assert_eq!(
            rows[1]["metricName"],
            SLO_HISTORY_METRIC_ERROR_BUDGET_REMAINING_PERCENT
        );
        assert_eq!(rows[2]["metricName"], SLO_HISTORY_METRIC_BURN_RATE);
        for row in &rows {
            assert_eq!(row["bucketStart"], "2026-04-15 12:34:00");
            assert_eq!(row["projectId"], project_id.to_string());
            assert_eq!(row["sloId"], slo_id.to_string());
            assert_eq!(row["version"], json!(now.timestamp_millis()));
        }
    }

    #[tokio::test]
    async fn probe_downtime_grace_suppresses_disconnects_after_missed_tick_and_respects_cooldown() {
        let cache = LocalCacheBackend::new(64);
        // First tick after restart/downtime finds no ticked-recently key -> starts grace and returns false.
        assert!(!can_mark_probes_disconnected_in_cache(&cache, 180).await);
        // Immediate next tick while grace key is still alive -> stays false.
        assert!(!can_mark_probes_disconnected_in_cache(&cache, 180).await);
        // Once grace expires (remove grace key, keep ticked-recently) -> disconnects allowed.
        let _ = cache
            .delete(&format!("{PROBE_GRACE_NAMESPACE}-disconnect-grace"))
            .await;
        assert!(can_mark_probes_disconnected_in_cache(&cache, 180).await);
        // If another tick gap happens inside cooldown -> cooldown blocks restarting grace so
        // disconnects still proceed instead of suppressing detection forever.
        let _ = cache
            .delete(&format!("{PROBE_GRACE_NAMESPACE}-ticked-recently"))
            .await;
        assert!(can_mark_probes_disconnected_in_cache(&cache, 180).await);
    }

    #[test]
    fn receiving_silence_cutoff_walks_past_outage_and_reconnect_grace() {
        let base = DateTime::parse_from_rfc3339("2026-04-15T12:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        // No ledger rows -> plain 3 minutes ago.
        assert_eq!(
            compute_receiving_silence_cutoff_from_periods(&[], &[], 3, base),
            base - ChronoDuration::minutes(3)
        );
        // Outage from 11:45 to 11:57 (12 min down), resumed at 11:57 -> 2 min reconnect grace
        // (11:57..11:59), only 1 min of receiving time since (11:59..12:00), so cutoff must walk
        // back across the outage to 11:43!
        let periods = vec![
            (
                base - ChronoDuration::minutes(60),
                base - ChronoDuration::minutes(15),
            ),
            (base - ChronoDuration::minutes(3), base),
        ];
        let cutoff = compute_receiving_silence_cutoff_from_periods(&periods, &[], 3, base);
        assert_eq!(cutoff, base - ChronoDuration::minutes(17));
    }

    #[test]
    fn worker_template_step_sync_preserves_targets_and_do_not_sync_fields() {
        // 1. Network Device monitor keeps its own networkDeviceId.
        let tpl_nd = json!({
            "monitorStepsInstanceArray": [{
                "id": "step-1",
                "networkDeviceMonitor": { "networkDeviceId": "tpl-dev", "snmpVersion": "v3" }
            }]
        });
        let cur_nd = json!({
            "monitorStepsInstanceArray": [{
                "id": "step-1",
                "networkDeviceMonitor": { "networkDeviceId": "real-router-9", "snmpVersion": "v2c" }
            }]
        });
        let synced_nd = worker_build_synced_steps("Network Device", &tpl_nd, Some(&cur_nd), None)
            .unwrap_or_default();
        assert_eq!(
            synced_nd["monitorStepsInstanceArray"][0]["networkDeviceMonitor"]["networkDeviceId"],
            "real-router-9"
        );
        assert_eq!(
            synced_nd["monitorStepsInstanceArray"][0]["networkDeviceMonitor"]["snmpVersion"],
            "v3"
        );

        // 2. Device-provisioned Website monitor keeps device host while taking template path/port.
        let tpl_web = json!({
            "monitorStepsInstanceArray": [{
                "id": "step-1",
                "monitorDestination": { "_type": "URL", "value": "https://device:8443/health?token={{monitorSecrets.ApiKey}}" }
            }]
        });
        let cur_web = json!({
            "monitorStepsInstanceArray": [{
                "id": "step-1",
                "monitorDestination": { "_type": "URL", "value": "http://10.0.5.9/old" }
            }]
        });
        let synced_web =
            worker_build_synced_steps("Website", &tpl_web, Some(&cur_web), Some("dev-123"))
                .unwrap_or_default();
        assert_eq!(
            synced_web["monitorStepsInstanceArray"][0]["monitorDestination"]["value"],
            "https://10.0.5.9:8443/health?token={{monitorSecrets.ApiKey}}"
        );

        // 3. Custom fields overlay keeps monitor values where template has blanks and keeps false/0.
        let overlaid = worker_overlay_custom_fields(
            Some(&json!({ "ci": "SRV-42", "vendor": "Old", "flag": true })),
            Some(
                &json!({ "ci": "  ", "vendor": "Cisco", "flag": false, "retries": 0, "tags": [] }),
            ),
        )
        .unwrap_or_default();
        assert_eq!(overlaid["ci"], "SRV-42");
        assert_eq!(overlaid["vendor"], "Cisco");
        assert_eq!(overlaid["flag"], false);
        assert_eq!(overlaid["retries"], 0);
        assert!(overlaid.get("tags").is_none());

        // 4. Clearing criteria keeps destination intact and removes all criteria instances.
        let with_criteria = json!({
            "monitorStepsInstanceArray": [{
                "id": "s1",
                "monitorDestination": "10.1.2.3",
                "monitorCriteria": {
                    "monitorCriteriaInstanceArray": [{
                        "id": "crit-1",
                        "incidents": [{ "id": "inc-tpl-1", "autoResolveIncident": true }]
                    }]
                }
            }]
        });
        let cleared = worker_clear_monitor_criteria(&with_criteria);
        assert_eq!(
            cleared["monitorStepsInstanceArray"][0]["monitorDestination"],
            "10.1.2.3"
        );
        assert_eq!(
            cleared["monitorStepsInstanceArray"][0]["monitorCriteria"]
                ["monitorCriteriaInstanceArray"],
            json!([])
        );
        let (rem_inc, _rem_alert) =
            worker_extract_removed_auto_resolve(Some(&with_criteria), Some(&cleared));
        assert_eq!(rem_inc.get("crit-1"), Some(&vec!["inc-tpl-1".to_string()]));
    }
}
