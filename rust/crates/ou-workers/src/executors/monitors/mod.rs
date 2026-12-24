//! Production executors for `Monitor` (10), `Probe` (4), `TelemetryMonitor` (1),
//! and `Slo` (1) worker jobs (4 domains, 16 core jobs).

mod affected_monitors;
mod no_probe_can_check;
mod probe_status;
mod template_change_auth;
mod template_sync;
#[cfg(test)]
mod tests;

pub use no_probe_can_check::{
    checked_again_job, no_probe_can_check_job, NO_PROBE_CAN_CHECK_JOB_NAME,
};
pub use probe_status::*;
pub use template_sync::*;

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::monitor_status_follow_up;
use crate::executors::monitor_status_timelines;
use crate::executors::probe_major_release;
use crate::executors::stored_checks::{self, StoredCheckLimits};
use crate::executors::support::{failed, ExecutorDeps};
use crate::queues::QueueName;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use no_probe_can_check::say_whether_a_probe_can_check;
use ou_db_pg::metadata::find_table;
use ou_jobs::{EnqueueJob, PgJobQueue};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use template_change_auth::{
    actor_can_read_template, is_db_refusal, read_monitor_name_as_actor, TemplateChangeActor,
    MONITOR_UNREACHABLE_MESSAGE,
};
use uuid::Uuid;

pub(super) const BATCH_LIMIT: i64 = 500;
pub(super) const PROBE_OFFLINE_AFTER_MINUTES: i64 = 3;
/// A change Running that has not written anything for this long was left by a worker that
/// stopped (`MONITOR_TEMPLATE_CHANGE_STALE_RUNNING_MS`).
pub(super) const TEMPLATE_CHANGE_STALE_RUNNING_MINUTES: i64 = 5;
/// A change that has gone quiet this long is looked at (`MONITOR_TEMPLATE_CHANGE_STALE_QUEUED_MS`).
pub(super) const TEMPLATE_CHANGE_STALE_QUEUED_MINUTES: i64 = 2;
/// A change Queued this long fails (`MONITOR_TEMPLATE_CHANGE_MAX_QUEUED_MS`).
pub(super) const TEMPLATE_CHANGE_MAX_QUEUED_HOURS: i64 = 6;
/// How often a change left behind is picked up again (`MAX_MONITOR_TEMPLATE_CHANGE_RESUMES`).
pub(super) const MAX_TEMPLATE_CHANGE_RESUMES: i32 = 3;
/// Why a monitor was not reached when the change failed (`MONITOR_NOT_REACHED_FAILED`).
pub(super) const MONITOR_NOT_REACHED_FAILED: &str = "The change stopped before it finished.";
pub(super) const RUN_TEMPLATE_CHANGES_JOB_NAME: &str = "MonitorTemplate:RunTemplateChanges";
pub(super) const CHECK_PROBE_STATUS_JOB_NAME: &str = "ProbeStatusMonitor:CheckProbeStatus";
pub(super) const EVENT_PROBE_STATUS_CHANGED_OWNER: &str =
    "Send probe status changed notification when I am the owner of the probe";
pub(super) const PROBE_GRACE_NAMESPACE: &str = "probe-connection-status";
pub(super) const PROBE_GRACE_MISSED_TICK_SECS: u64 = 120;
pub(super) const PROBE_GRACE_COOLDOWN_SECS: u64 = 10 * 60;
pub(super) const RECEIVING_GAP_THRESHOLD_MS: i64 = 90_000;
pub(super) const RECEIVING_RECONNECT_GRACE_MS: i64 = 2 * 60 * 1_000;
pub(super) const RECEIVING_OPEN_GAP_MAX_TRUST_MS: i64 = 60 * 60 * 1_000;
pub(super) const RECEIVING_MAX_EXTENSION_MS: i64 = 24 * 60 * 60 * 1_000;

/// The jobs of these domains that Node's catalog does not have.
static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: NO_PROBE_CAN_CHECK_JOB_NAME,
    domain: JobDomain::Monitor,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

/// Registers executors for [`JobDomain::Monitor`], [`JobDomain::Probe`] and
/// [`JobDomain::TelemetryMonitor`]. The SLO domain's one job, `Slo:EvaluateSlos`, is
/// `ou_domain_platform`'s ([`crate::catalog::RUN_BY_A_DOMAIN_CRATE`]).
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(MonitorsExecutor { deps: deps.clone() });
    for domain in [
        JobDomain::Monitor,
        JobDomain::Probe,
        JobDomain::TelemetryMonitor,
    ] {
        registry.register_domain(domain, Arc::clone(&executor));
    }
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

/// Executes monitor, probe and telemetry monitor domain jobs.
#[derive(Debug, Clone)]
pub struct MonitorsExecutor {
    pub(super) deps: ExecutorDeps,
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
                return monitor_status_timelines::keep_current_state_consistent(&self.deps, ctx)
                    .await;
            }
            "Monitor:TrimAgedStoredChecks" => {
                return stored_checks::trim_aged_stored_checks(
                    &self.deps,
                    ctx,
                    &StoredCheckLimits::default(),
                )
                .await;
            }
            "Monitor:TrimOversizedStoredChecks" => {
                return stored_checks::trim_oversized_stored_checks(
                    &self.deps,
                    ctx,
                    &StoredCheckLimits::default(),
                )
                .await;
            }
            "Monitor:ClearStoredLogScreenshots" => {
                return stored_checks::clear_stored_log_screenshots(
                    &self.deps,
                    ctx,
                    &StoredCheckLimits::default(),
                )
                .await;
            }
            "MonitorTemplate:SweepTemplateChanges" => {
                sweep_template_changes(&self.deps, &ctx.deadline).await?
            }
            "MonitorTemplate:RunTemplateChanges" => run_template_changes(&self.deps, ctx).await?,
            "MonitorStatusTimeline:FollowUpStatusChanges" => {
                monitor_status_follow_up::follow_up_status_changes(&self.deps, ctx).await?
            }
            NO_PROBE_CAN_CHECK_JOB_NAME => say_whether_a_probe_can_check(&self.deps, ctx).await?,
            "Probe:UpdateConnectionStatus" => {
                update_probe_connection_status(&self.deps, &ctx.deadline).await?
            }
            "IncomingEmailMonitor:CheckOnlineStatus"
            | "IncomingRequestMonitor:CheckHeartbeat"
            | "Probe:UpdateBehind"
            | "ProbeStatusMonitor:CheckProbeStatus"
            | "ServerMonitor:CheckOnlineStatus"
            | "TelemetryMonitor:MonitorTelemetryMonitor" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by ou_monitor, whose executor for it this process did not register.",
                    spec.name
                )));
            }
            probe_major_release::PROBE_MAJOR_RELEASE_JOB_NAME => {
                return probe_major_release::run(&self.deps, ctx).await;
            }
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

/// `MonitorTemplate:SweepTemplateChanges` (`MonitorTemplateChangeRunner.sweep`), every minute:
/// the backstop of changes of monitors' template. A change that has gone quiet is picked up
/// where it stopped (a Running change resumes past the monitors it dealt with, which are
/// never touched again), up to three times, and one that cannot go on fails with a sentence
/// saying what was kept and how to try the rest again.
pub(super) async fn sweep_template_changes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let quiet_before = now - ChronoDuration::minutes(TEMPLATE_CHANGE_STALE_QUEUED_MINUTES);
    let stale = sqlx::query(
        r#"SELECT "_id", "projectId", "status", "resumeCount", "createdAt", "updatedAt",
                  "monitorIds", "results", "progress"
           FROM "MonitorTemplateChange"
           WHERE "deletedAt" IS NULL
             AND "status" IN ('Queued', 'Running')
             AND "updatedAt" < $1
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT 10000"#,
    )
    .bind(quiet_before)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut picked_up = 0_u64;
    let queue = PgJobQueue::new(deps.pool.clone());
    let _ = queue.ensure_schema().await;
    for row in stale {
        if deadline.has_passed() {
            break;
        }
        let change_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let status: String = row.try_get("status").map_err(failed)?;
        let created_at: DateTime<Utc> = row.try_get("createdAt").map_err(failed)?;
        let updated_at: DateTime<Utc> = row.try_get("updatedAt").map_err(failed)?;
        if status == "Running" {
            if now - updated_at < ChronoDuration::minutes(TEMPLATE_CHANGE_STALE_RUNNING_MINUTES) {
                continue;
            }
            let resume_count: i32 = row.try_get("resumeCount").map_err(failed)?;
            if resume_count >= MAX_TEMPLATE_CHANGE_RESUMES {
                fail_template_change(
                    &deps.pool,
                    &row,
                    "The change stopped before it finished, more often than it is picked up again. What it changed is kept: retry the monitors it did not reach.",
                )
                .await;
                continue;
            }
            sqlx::query(
                r#"UPDATE "MonitorTemplateChange"
                   SET "resumeCount" = "resumeCount" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "status" = 'Running'"#,
            )
            .bind(change_id)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        } else if now - created_at > ChronoDuration::hours(TEMPLATE_CHANGE_MAX_QUEUED_HOURS) {
            fail_template_change(
                &deps.pool,
                &row,
                "The change waited too long to start. Nothing was changed: start it again.",
            )
            .await;
            continue;
        }
        // Run it again, under the key a change is queued with, so a change whose job is
        // still queued or running is not queued twice.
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
        job.idempotency_key = Some(format!("monitor-template-change:{change_id}"));
        match queue.enqueue(&job).await {
            Ok(_) => picked_up += 1,
            Err(error) => tracing::error!(
                error = %error,
                "Monitor template change: could not queue change {change_id} again; the next sweep tries again."
            ),
        }
    }
    Ok(picked_up)
}

/// Fails a change that cannot go on (`failChange`): every monitor it did not reach is listed
/// as not reached, because the change stopped before it finished, and the change says why.
/// What it changed is kept. A failure to record it is logged; the next sweep tries again.
pub(super) async fn fail_template_change(
    pool: &PgPool,
    row: &sqlx::postgres::PgRow,
    message: &str,
) {
    let change_id: Option<Uuid> = row.try_get("_id").ok();
    let monitor_ids: Vec<String> = row
        .try_get::<Option<Value>, _>("monitorIds")
        .ok()
        .flatten()
        .and_then(|ids| ids.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|id| id.as_str().map(ToString::to_string))
        .collect();
    let mut results = row
        .try_get::<Option<Value>, _>("results")
        .ok()
        .flatten()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({ "lines": [], "processedCount": 0 }));
    let mut progress = row
        .try_get::<Option<Value>, _>("progress")
        .ok()
        .flatten()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let processed = results
        .get("processedCount")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let mut not_reached = progress
        .get("notReached")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut lines = results
        .get("lines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for monitor_id in monitor_ids.iter().skip(processed) {
        lines.push(json!({
            "monitorId": monitor_id,
            "outcome": "notReached",
            "reason": MONITOR_NOT_REACHED_FAILED,
        }));
        not_reached += 1;
    }
    results["lines"] = Value::Array(lines);
    results["processedCount"] = json!(monitor_ids.len());
    progress["total"] = json!(monitor_ids.len());
    progress["processed"] = json!(monitor_ids.len());
    progress["notReached"] = json!(not_reached);
    let written = sqlx::query(
        r#"UPDATE "MonitorTemplateChange"
           SET "status" = 'Failed',
               "error" = $2,
               "results" = $3,
               "progress" = $4,
               "completedAt" = NOW(),
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "status" NOT IN ('Completed', 'Cancelled')"#,
    )
    .bind(change_id)
    .bind(message)
    .bind(&results)
    .bind(&progress)
    .execute(pool)
    .await;
    if let Err(error) = written {
        tracing::error!(
            error = %error,
            "Monitor template change {change_id:?}: could not record that it failed."
        );
    }
}

#[derive(Debug, Clone)]
pub(super) struct LoadedTemplate {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) monitor_type: String,
    pub(super) monitor_steps: Option<Value>,
    pub(super) monitoring_interval: Option<String>,
    pub(super) minimum_probe_agreement: Option<i32>,
    pub(super) custom_fields: Option<Value>,
    pub(super) label_ids: Vec<Uuid>,
}

/// Executes a one-off `MonitorTemplate:RunTemplateChanges` job for a specific change ID
/// and/or drains remaining queued changes for `projectId` (`#14423` Finding 3).
pub(super) async fn run_template_changes(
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

fn template_change_advisory_lock_key(change_id: Uuid) -> i64 {
    let bytes = change_id.as_bytes();
    let hi = i64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]);
    let lo = i64::from_be_bytes([
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    ]);
    // Domain-separated XOR hash for MonitorTemplateChange advisory locking.
    hi ^ lo ^ 0x4d54_4348_4c4f_434b_i64
}

pub(super) async fn execute_single_template_change(
    deps: &ExecutorDeps,
    change_id: Uuid,
    deadline: &JobDeadline,
) -> Result<bool, HandlerError> {
    // Serialize concurrent rollouts of the same MonitorTemplateChange across worker pods
    // using a PostgreSQL session advisory lock on a pinned connection (#16143).
    let lock_key = template_change_advisory_lock_key(change_id);
    let mut lock_conn = deps.pool.acquire().await.map_err(failed)?;
    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(lock_key)
        .fetch_one(&mut *lock_conn)
        .await
        .map_err(failed)?;
    if !acquired {
        return Ok(false);
    }

    let result = run_claimed_template_change(deps, change_id, deadline).await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(lock_key)
        .execute(&mut *lock_conn)
        .await;
    drop(lock_conn);
    result
}

async fn persist_template_change_progress(
    pool: &PgPool,
    change_id: Uuid,
    status: &str,
    target_ids: &[String],
    lines: &[Value],
    resolved_incidents: u64,
    resolved_alerts: u64,
) -> Result<(), HandlerError> {
    persist_template_change_state(
        pool,
        &TemplateChangePersistState {
            change_id,
            status,
            target_ids,
            lines,
            resolved_incidents,
            resolved_alerts,
            is_template_deleted: false,
            is_auto_import_rule_pointed: None,
            auto_import_rule_error: None,
            error_message: None,
            mark_completed: status != "Running",
        },
    )
    .await
}

struct ClaimedTemplateChange {
    change_id: Uuid,
    project_id: Uuid,
    template_id: Option<Uuid>,
    template_name_snapshot: Option<String>,
    kind: String,
    apply_template_settings: bool,
    clear_template_settings: bool,
    delete_template_when_done: bool,
    target_ids: Vec<String>,
    lines: Vec<Value>,
    processed_ids: HashSet<String>,
    resolved_incidents: u64,
    resolved_alerts: u64,
    stopped: bool,
    auto_import_rule_id: Option<Uuid>,
    alert_policy_id: Option<Uuid>,
    created_by_user_id: Option<Uuid>,
}

impl ClaimedTemplateChange {
    async fn fail(
        &mut self,
        pool: &PgPool,
        line_reason: &str,
        error_message: &str,
    ) -> Result<(), HandlerError> {
        mark_remaining_not_reached(
            &self.target_ids,
            &mut self.processed_ids,
            &mut self.lines,
            line_reason,
        );
        persist_template_change_state(
            pool,
            &TemplateChangePersistState {
                change_id: self.change_id,
                status: "Failed",
                target_ids: &self.target_ids,
                lines: &self.lines,
                resolved_incidents: self.resolved_incidents,
                resolved_alerts: self.resolved_alerts,
                is_template_deleted: false,
                is_auto_import_rule_pointed: None,
                auto_import_rule_error: None,
                error_message: Some(error_message),
                mark_completed: true,
            },
        )
        .await
    }
}

async fn claim_template_change_row(
    pool: &PgPool,
    change_id: Uuid,
) -> Result<Option<ClaimedTemplateChange>, HandlerError> {
    let claimed = sqlx::query(
        r#"UPDATE "MonitorTemplateChange"
           SET "status" = 'Running',
               "startedAt" = COALESCE("startedAt", NOW()),
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND (
                 "status" IN ('Pending', 'Queued')
                 OR ("status" = 'Running' AND COALESCE("resumeCount", 0) > 0)
             )
           RETURNING "projectId", "monitorTemplateId", "monitorTemplateName",
                     "settings", "monitorIds", "results", "progress",
                     "stopRequestedAt", "networkDeviceAutoImportRuleId",
                     "networkAlertPolicyId", "createdByUserId""#,
    )
    .bind(change_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;

    let Some(row) = claimed else {
        return Ok(None);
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
    let alert_policy_id: Option<Uuid> = row.try_get("networkAlertPolicyId").map_err(failed)?;
    let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId").map_err(failed)?;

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
    let lines: Vec<Value> = existing_results
        .get("lines")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let processed_ids: HashSet<String> = lines
        .iter()
        .filter_map(|line| line.get("monitorId").and_then(Value::as_str))
        .map(str::to_ascii_lowercase)
        .collect();
    let resolved_incidents = existing_progress
        .get("resolvedIncidents")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let resolved_alerts = existing_progress
        .get("resolvedAlerts")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    Ok(Some(ClaimedTemplateChange {
        change_id,
        project_id,
        template_id,
        template_name_snapshot,
        kind,
        apply_template_settings,
        clear_template_settings,
        delete_template_when_done,
        target_ids,
        lines,
        processed_ids,
        resolved_incidents,
        resolved_alerts,
        stopped: initial_stop_requested.is_some(),
        auto_import_rule_id,
        alert_policy_id,
        created_by_user_id,
    }))
}

async fn run_claimed_template_change(
    deps: &ExecutorDeps,
    change_id: Uuid,
    deadline: &JobDeadline,
) -> Result<bool, HandlerError> {
    let Some(mut run) = claim_template_change_row(&deps.pool, change_id).await? else {
        return Ok(false);
    };

    let mut actor = match TemplateChangeActor::load(
        deps,
        run.project_id,
        run.created_by_user_id,
        run.alert_policy_id,
    )
    .await
    {
        Ok(actor) => actor,
        Err(reason) => {
            run.fail(&deps.pool, MONITOR_NOT_REACHED_FAILED, &reason)
                .await?;
            return Ok(true);
        }
    };

    let loaded_template = if let Some(tid) = run.template_id {
        if actor_can_read_template(deps, &actor, tid).await? {
            load_monitor_template_for_worker(&deps.pool, run.project_id, tid)
                .await
                .map_err(failed)?
        } else {
            None
        }
    } else {
        None
    };

    if run.kind == "link" && loaded_template.is_none() {
        let missing_msg = match run
            .template_name_snapshot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => format!(
                "The template \"{name}\" was deleted, or you may no longer read it, so no monitor was linked to it. What was changed is kept."
            ),
            None => "This monitor template was not found.".to_string(),
        };
        run.fail(&deps.pool, &missing_msg, &missing_msg).await?;
        return Ok(true);
    }

    let effective_template_name = loaded_template
        .as_ref()
        .map(|t| t.name.clone())
        .or_else(|| run.template_name_snapshot.clone())
        .unwrap_or_default();

    let flush_every = if run.target_ids.len() <= 25 {
        1usize
    } else {
        10usize
    };
    let mut since_flush = 0usize;

    let target_ids_snapshot = run.target_ids.clone();
    for mid in &target_ids_snapshot {
        if run.processed_ids.contains(&mid.to_ascii_lowercase()) {
            continue;
        }
        if deadline.has_passed() {
            // Leave status as Running so sweep can resume remaining monitors.
            persist_template_change_progress(
                &deps.pool,
                change_id,
                "Running",
                &run.target_ids,
                &run.lines,
                run.resolved_incidents,
                run.resolved_alerts,
            )
            .await?;
            return Ok(true);
        }
        if !run.stopped {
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
                run.stopped = true;
            }
        }
        if run.stopped {
            if run.processed_ids.insert(mid.to_ascii_lowercase()) {
                run.lines.push(json!({
                    "monitorId": mid,
                    "outcome": "notReached",
                    "reason": "Stopped before this monitor was reached.",
                }));
            }
            continue;
        }

        if let Err(reason) = actor.refresh_if_due(deps).await {
            run.fail(&deps.pool, MONITOR_NOT_REACHED_FAILED, &reason)
                .await?;
            return Ok(true);
        }

        let (line, inc_res, alert_res) = process_single_monitor_in_template_change(
            deps,
            &actor,
            &TemplateMonitorChangeInput {
                project_id: run.project_id,
                monitor_id_str: mid,
                kind: &run.kind,
                target_template_id: run.template_id,
                template: loaded_template.as_ref(),
                template_name: &effective_template_name,
                apply_template_settings: run.apply_template_settings,
                clear_template_settings: run.clear_template_settings,
            },
        )
        .await;
        run.processed_ids.insert(mid.to_ascii_lowercase());
        run.lines.push(line);
        run.resolved_incidents = run.resolved_incidents.saturating_add(inc_res);
        run.resolved_alerts = run.resolved_alerts.saturating_add(alert_res);
        since_flush += 1;

        if since_flush >= flush_every {
            since_flush = 0;
            persist_template_change_progress(
                &deps.pool,
                change_id,
                "Running",
                &run.target_ids,
                &run.lines,
                run.resolved_incidents,
                run.resolved_alerts,
            )
            .await?;
        }
    }

    if run.stopped {
        persist_template_change_progress(
            &deps.pool,
            change_id,
            "Stopped",
            &run.target_ids,
            &run.lines,
            run.resolved_incidents,
            run.resolved_alerts,
        )
        .await?;
        return Ok(true);
    }

    let mut is_template_deleted = false;
    let mut is_auto_import_rule_pointed: Option<bool> = None;
    let mut auto_import_rule_error: Option<String> = None;

    if run.delete_template_when_done && run.kind == "unlink" {
        if let Some(tid) = run.template_id {
            is_template_deleted =
                try_delete_unlinked_template(deps, &actor, run.project_id, tid).await;
        }
    }

    if let (Some(rule_id), Some(tid)) = (run.auto_import_rule_id, run.template_id) {
        if run.kind == "link" {
            let (pointed, err_msg) =
                try_point_auto_import_rule(deps, &actor, run.project_id, rule_id, tid).await;
            is_auto_import_rule_pointed = pointed;
            auto_import_rule_error = err_msg;
        }
    }

    persist_template_change_state(
        &deps.pool,
        &TemplateChangePersistState {
            change_id,
            status: "Completed",
            target_ids: &run.target_ids,
            lines: &run.lines,
            resolved_incidents: run.resolved_incidents,
            resolved_alerts: run.resolved_alerts,
            is_template_deleted,
            is_auto_import_rule_pointed,
            auto_import_rule_error: auto_import_rule_error.as_deref(),
            error_message: None,
            mark_completed: true,
        },
    )
    .await?;

    Ok(true)
}

pub(super) async fn load_monitor_template_for_worker(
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
    .await?;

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

#[derive(Clone)]
struct LoadedMonitorForTemplate {
    monitor_id: Uuid,
    monitor_id_str: String,
    monitor_name: String,
    monitor_type: String,
    current_template_id: Option<Uuid>,
    current_steps: Option<Value>,
    current_interval: Option<String>,
    current_agreement: Option<i32>,
    current_custom_fields: Option<Value>,
    auto_dev_id: Option<String>,
}

async fn apply_link_template_to_monitor(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    project_id: Uuid,
    mon: LoadedMonitorForTemplate,
    template: Option<&LoadedTemplate>,
    template_name: &str,
    apply_template_settings: bool,
) -> (Value, u64, u64) {
    let pool = &deps.pool;
    let Some(tpl) = template else {
        return (
            json!({
                "monitorId": mon.monitor_id_str,
                "monitorName": mon.monitor_name,
                "outcome": "failed",
                "reason": "This monitor template was not found.",
            }),
            0,
            0,
        );
    };
    if !tpl.monitor_type.is_empty()
        && !mon.monitor_type.is_empty()
        && !tpl.monitor_type.eq_ignore_ascii_case(&mon.monitor_type)
    {
        return (
            json!({
                "monitorId": mon.monitor_id_str,
                "monitorName": mon.monitor_name,
                "outcome": "failed",
                "reason": format!(
                    "This monitor's type is {}, and this template's type is {}. Only monitors of the template's type can be linked to it.",
                    mon.monitor_type, tpl.monitor_type
                ),
            }),
            0,
            0,
        );
    }
    if mon.current_template_id == Some(tpl.id) && !apply_template_settings {
        return (
            json!({
                "monitorId": mon.monitor_id_str,
                "monitorName": mon.monitor_name,
                "outcome": "unchanged",
            }),
            0,
            0,
        );
    }

    let mut new_steps = mon.current_steps.clone();
    let mut new_interval = mon.current_interval;
    let mut new_agreement = mon.current_agreement;
    let mut new_custom_fields = mon.current_custom_fields.clone();

    if apply_template_settings {
        if let Some(tpl_steps) = tpl.monitor_steps.as_ref() {
            let effective_type = if !tpl.monitor_type.trim().is_empty() {
                tpl.monitor_type.as_str()
            } else {
                mon.monitor_type.as_str()
            };
            match worker_build_synced_steps(
                effective_type,
                tpl_steps,
                mon.current_steps.as_ref(),
                mon.auto_dev_id.as_deref(),
            ) {
                Ok(merged) => new_steps = Some(merged),
                Err(reason) => {
                    return (
                        json!({
                            "monitorId": mon.monitor_id_str,
                            "monitorName": mon.monitor_name,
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
            mon.current_custom_fields.as_ref(),
            tpl.custom_fields.as_ref(),
        ) {
            new_custom_fields = Some(overlaid);
        }
    }

    let Some(monitor_table) = find_table("Monitor") else {
        return (
            json!({
                "monitorId": mon.monitor_id_str,
                "monitorName": mon.monitor_name,
                "outcome": "failed",
                "reason": "Monitor table missing from schema.",
            }),
            0,
            0,
        );
    };

    let mut patch = Map::new();
    patch.insert(
        "monitorTemplateId".to_string(),
        Value::String(tpl.id.to_string()),
    );
    if apply_template_settings {
        if let Some(steps) = new_steps.clone() {
            patch.insert("monitorSteps".to_string(), steps);
        }
        if let Some(interval) = new_interval {
            patch.insert("monitoringInterval".to_string(), Value::String(interval));
        }
        if let Some(agree) = new_agreement {
            patch.insert("minimumProbeAgreement".to_string(), json!(agree));
        }
        if let Some(cf) = new_custom_fields {
            patch.insert("customFields".to_string(), cf);
        }
        if !tpl.label_ids.is_empty() {
            let label_vals: Vec<Value> = tpl
                .label_ids
                .iter()
                .map(|id| Value::String(id.to_string()))
                .collect();
            patch.insert("labels".to_string(), Value::Array(label_vals));
        }
    }

    match deps
        .service
        .update_one_by_id(monitor_table, mon.monitor_id, patch, None, actor.props())
        .await
    {
        Ok(0) => {
            return (
                skipped_monitor_line(
                    &mon.monitor_id_str,
                    read_monitor_name_as_actor(deps, actor, mon.monitor_id).await,
                    MONITOR_UNREACHABLE_MESSAGE,
                ),
                0,
                0,
            );
        }
        Ok(_) => {}
        Err(err) => {
            let outcome = if is_db_refusal(&err) {
                "skipped"
            } else {
                "failed"
            };
            return (
                json!({
                    "monitorId": mon.monitor_id_str,
                    "monitorName": mon.monitor_name,
                    "outcome": outcome,
                    "reason": err.to_string(),
                }),
                0,
                0,
            );
        }
    }

    let (ri, ra) = if apply_template_settings {
        resolve_removed_criteria_in_worker(
            pool,
            &RemovedCriteriaContext {
                project_id,
                monitor_id: mon.monitor_id,
                monitor_name: &mon.monitor_name,
                template_name,
                because: WorkerCriteriaReplacedBecause::LinkedToTemplate,
                old_steps: mon.current_steps.as_ref(),
                new_steps: new_steps.as_ref(),
            },
        )
        .await
    } else {
        (0, 0)
    };

    (
        json!({
            "monitorId": mon.monitor_id_str,
            "monitorName": mon.monitor_name,
            "outcome": "changed",
        }),
        ri,
        ra,
    )
}

async fn apply_unlink_template_from_monitor(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    project_id: Uuid,
    mon: LoadedMonitorForTemplate,
    target_template_id: Option<Uuid>,
    template_name: &str,
    clear_template_settings: bool,
) -> (Value, u64, u64) {
    let pool = &deps.pool;
    match (target_template_id, mon.current_template_id) {
        (Some(wanted), Some(actual)) if wanted != actual => {
            return (
                json!({
                    "monitorId": mon.monitor_id_str,
                    "monitorName": mon.monitor_name,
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
                    "monitorId": mon.monitor_id_str,
                    "monitorName": mon.monitor_name,
                    "outcome": "unchanged",
                }),
                0,
                0,
            );
        }
        _ => {}
    }

    let is_clearing =
        clear_template_settings && worker_has_monitor_criteria(mon.current_steps.as_ref());
    let new_steps = if is_clearing {
        mon.current_steps
            .as_ref()
            .map(worker_clear_monitor_criteria)
    } else {
        mon.current_steps.clone()
    };

    let Some(monitor_table) = find_table("Monitor") else {
        return (
            json!({
                "monitorId": mon.monitor_id_str,
                "monitorName": mon.monitor_name,
                "outcome": "failed",
                "reason": "Monitor table missing from schema.",
            }),
            0,
            0,
        );
    };

    let mut patch = Map::new();
    patch.insert("monitorTemplateId".to_string(), Value::Null);
    if is_clearing {
        if let Some(steps) = new_steps.clone() {
            patch.insert("monitorSteps".to_string(), steps);
        }
    }

    match deps
        .service
        .update_one_by_id(monitor_table, mon.monitor_id, patch, None, actor.props())
        .await
    {
        Ok(0) => {
            return (
                skipped_monitor_line(
                    &mon.monitor_id_str,
                    read_monitor_name_as_actor(deps, actor, mon.monitor_id).await,
                    MONITOR_UNREACHABLE_MESSAGE,
                ),
                0,
                0,
            );
        }
        Ok(_) => {}
        Err(err) => {
            let outcome = if is_db_refusal(&err) {
                "skipped"
            } else {
                "failed"
            };
            return (
                json!({
                    "monitorId": mon.monitor_id_str,
                    "monitorName": mon.monitor_name,
                    "outcome": outcome,
                    "reason": err.to_string(),
                }),
                0,
                0,
            );
        }
    }

    let effective_tpl_name = if !template_name.is_empty() {
        template_name.to_string()
    } else if let Some(prev_tid) = mon.current_template_id {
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
            &RemovedCriteriaContext {
                project_id,
                monitor_id: mon.monitor_id,
                monitor_name: &mon.monitor_name,
                template_name: &effective_tpl_name,
                because: WorkerCriteriaReplacedBecause::ClearedOnUnlink,
                old_steps: mon.current_steps.as_ref(),
                new_steps: new_steps.as_ref(),
            },
        )
        .await
    } else {
        (0, 0)
    };

    (
        json!({
            "monitorId": mon.monitor_id_str,
            "monitorName": mon.monitor_name,
            "outcome": "changed",
        }),
        ri,
        ra,
    )
}

pub(super) struct TemplateMonitorChangeInput<'a> {
    pub(super) project_id: Uuid,
    pub(super) monitor_id_str: &'a str,
    pub(super) kind: &'a str,
    pub(super) target_template_id: Option<Uuid>,
    pub(super) template: Option<&'a LoadedTemplate>,
    pub(super) template_name: &'a str,
    pub(super) apply_template_settings: bool,
    pub(super) clear_template_settings: bool,
}

fn skipped_monitor_line(monitor_id: &str, monitor_name: Option<String>, reason: &str) -> Value {
    let mut obj = Map::new();
    obj.insert(
        "monitorId".to_string(),
        Value::String(monitor_id.to_string()),
    );
    if let Some(name) = monitor_name {
        obj.insert("monitorName".to_string(), Value::String(name));
    }
    obj.insert("outcome".to_string(), Value::String("skipped".to_string()));
    obj.insert("reason".to_string(), Value::String(reason.to_string()));
    Value::Object(obj)
}

fn mark_remaining_not_reached(
    target_ids: &[String],
    processed_ids: &mut HashSet<String>,
    lines: &mut Vec<Value>,
    reason: &str,
) {
    for mid in target_ids {
        if processed_ids.insert(mid.to_ascii_lowercase()) {
            lines.push(json!({
                "monitorId": mid,
                "outcome": "notReached",
                "reason": reason,
            }));
        }
    }
}

async fn process_single_monitor_in_template_change(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    input: &TemplateMonitorChangeInput<'_>,
) -> (Value, u64, u64) {
    let pool = &deps.pool;
    let TemplateMonitorChangeInput {
        project_id,
        monitor_id_str,
        kind,
        target_template_id,
        template,
        template_name,
        apply_template_settings,
        clear_template_settings,
    } = *input;
    let Ok(monitor_id) = Uuid::parse_str(monitor_id_str) else {
        return (
            json!({
                "monitorId": monitor_id_str,
                "outcome": "skipped",
                "reason": "This monitor was not recognised. Reload the page, select the monitors again, then try again.",
            }),
            0,
            0,
        );
    };

    // Enforce caller's per-record Update RBAC (label + Owned scopes + blocks) BEFORE
    // reading or mutating any monitor row (`#16543`).
    if !actor.props().is_root && !actor.props().is_master_admin {
        let Some(monitor_table) = find_table("Monitor") else {
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "outcome": "failed",
                    "reason": "Monitor table missing from schema.",
                }),
                0,
                0,
            );
        };
        let id_select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        match deps
            .service
            .find_one_updatable_by_id(monitor_table, monitor_id, &id_select, actor.props())
            .await
        {
            Ok(Some(_)) => {}
            Ok(None) => {
                let visible_name = read_monitor_name_as_actor(deps, actor, monitor_id).await;
                return (
                    skipped_monitor_line(monitor_id_str, visible_name, MONITOR_UNREACHABLE_MESSAGE),
                    0,
                    0,
                );
            }
            Err(err) => {
                let visible_name = read_monitor_name_as_actor(deps, actor, monitor_id).await;
                let outcome = if is_db_refusal(&err) {
                    "skipped"
                } else {
                    "failed"
                };
                let mut obj = Map::new();
                obj.insert(
                    "monitorId".to_string(),
                    Value::String(monitor_id_str.to_string()),
                );
                if let Some(name) = visible_name {
                    obj.insert("monitorName".to_string(), Value::String(name));
                }
                obj.insert("outcome".to_string(), Value::String(outcome.to_string()));
                obj.insert("reason".to_string(), Value::String(err.to_string()));
                return (Value::Object(obj), 0, 0);
            }
        }
    }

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
                skipped_monitor_line(monitor_id_str, None, MONITOR_UNREACHABLE_MESSAGE),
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

    let mon = LoadedMonitorForTemplate {
        monitor_id,
        monitor_id_str: monitor_id_str.to_string(),
        monitor_name: mon_row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default(),
        monitor_type: mon_row
            .try_get::<Option<String>, _>("monitorType")
            .ok()
            .flatten()
            .unwrap_or_default(),
        current_template_id: mon_row
            .try_get::<Option<Uuid>, _>("monitorTemplateId")
            .ok()
            .flatten(),
        current_steps: mon_row
            .try_get::<Option<Value>, _>("monitorSteps")
            .ok()
            .flatten(),
        current_interval: mon_row
            .try_get::<Option<String>, _>("monitoringInterval")
            .ok()
            .flatten(),
        current_agreement: mon_row
            .try_get::<Option<i32>, _>("minimumProbeAgreement")
            .ok()
            .flatten(),
        current_custom_fields: mon_row
            .try_get::<Option<Value>, _>("customFields")
            .ok()
            .flatten(),
        auto_dev_id: mon_row
            .try_get::<Option<Uuid>, _>("autoProvisionedNetworkDeviceId")
            .ok()
            .flatten()
            .map(|u| u.to_string()),
    };

    if kind == "link" {
        apply_link_template_to_monitor(
            deps,
            actor,
            project_id,
            mon,
            template,
            template_name,
            apply_template_settings,
        )
        .await
    } else {
        apply_unlink_template_from_monitor(
            deps,
            actor,
            project_id,
            mon,
            target_template_id,
            template_name,
            clear_template_settings,
        )
        .await
    }
}

async fn try_delete_unlinked_template(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    project_id: Uuid,
    template_id: Uuid,
) -> bool {
    let pool = &deps.pool;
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

    let Some(tpl_table) = find_table("MonitorTemplate") else {
        return false;
    };
    deps.service
        .delete_one_by_id(tpl_table, template_id, false, actor.props())
        .await
        .is_ok_and(|deleted| deleted > 0)
}

async fn try_point_auto_import_rule(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    project_id: Uuid,
    rule_id: Uuid,
    target_template_id: Uuid,
) -> (Option<bool>, Option<String>) {
    let pool = &deps.pool;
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

    let Some(rule_table) = find_table("NetworkDeviceAutoImportRule") else {
        return (
            Some(false),
            Some("NetworkDeviceAutoImportRule table missing from schema.".to_string()),
        );
    };
    let mut patch = Map::new();
    patch.insert(
        "monitorTemplateId".to_string(),
        Value::String(target_template_id.to_string()),
    );
    match deps
        .service
        .update_one_by_id(rule_table, rule_id, patch, None, actor.props())
        .await
    {
        Ok(0) => (
            Some(false),
            Some("You do not have permission to update this auto import rule.".to_string()),
        ),
        Ok(_) => (Some(true), None),
        Err(err) => (Some(false), Some(err.to_string())),
    }
}

pub(super) struct TemplateChangePersistState<'a> {
    pub(super) change_id: Uuid,
    pub(super) status: &'a str,
    pub(super) target_ids: &'a [String],
    pub(super) lines: &'a [Value],
    pub(super) resolved_incidents: u64,
    pub(super) resolved_alerts: u64,
    pub(super) is_template_deleted: bool,
    pub(super) is_auto_import_rule_pointed: Option<bool>,
    pub(super) auto_import_rule_error: Option<&'a str>,
    pub(super) error_message: Option<&'a str>,
    pub(super) mark_completed: bool,
}

pub(super) async fn persist_template_change_state(
    pool: &PgPool,
    state: &TemplateChangePersistState<'_>,
) -> Result<(), HandlerError> {
    let TemplateChangePersistState {
        change_id,
        status,
        target_ids,
        lines,
        resolved_incidents,
        resolved_alerts,
        is_template_deleted,
        is_auto_import_rule_pointed,
        auto_import_rule_error,
        error_message,
        mark_completed,
    } = *state;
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
