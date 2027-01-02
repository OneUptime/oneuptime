//! Production executors for `Monitor` (10), `Probe` (4), `TelemetryMonitor` (1),
//! and `Slo` (1) worker jobs (4 domains, 16 core jobs).

mod affected_monitors;
mod connection_news;
mod criteria_not_judged;
mod given_up;
mod no_probe_can_check;
mod owner_notices;
mod probe_behind_notice;
mod probe_status;
mod probes_news;
mod rule_move;
mod template_change_auth;
mod template_change_requests;
mod template_end;
mod template_sync;
#[cfg(test)]
mod tests;
mod without_probe;

pub use criteria_not_judged::{
    criteria_not_judged_job, monitor_over_limit_job, CRITERIA_NOT_JUDGED_JOB_NAME,
};
pub use given_up::{not_judged_job, not_opened_job, NotOpened, NOT_OPENED_JOB_NAME};
pub use no_probe_can_check::{
    checked_again_job, no_probe_can_check_job, no_probe_can_ping_job, NO_PROBE_CAN_CHECK_JOB_NAME,
    NO_PROBE_NOTICE_JOB_NAME,
};
pub use probe_behind_notice::{tell_owners_of_waiting_devices, DevicePollsBehind};
pub use probe_status::*;
pub use template_change_requests::{
    queue_template_change, stop_template_change, MONITOR_NOT_REACHED_STOPPED,
};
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
use crate::owed_notices::register_notice;
use crate::queues::QueueName;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use connection_news::{tell_of_connection, TELL_OF_CONNECTION_JOB_NAME};
use criteria_not_judged::say_which_criteria_are_not_judged;
use given_up::say_what_was_not_opened;
use no_probe_can_check::{say_whether_a_probe_can_check, MonitorCheckNotice};
use ou_db_pg::metadata::find_table;
use ou_db_pg::DbError;
use ou_jobs::lock::SharedLock;
use ou_jobs::PgJobQueue;
use ou_model_hooks::monitor_of_template::{
    has_template_custom_field_defaults, intervals_differ, overlay_template_custom_fields,
    steps_differ, Targets,
};
use ou_model_hooks::monitor_template_change::{
    stamp_policies_on_template, within_criteria_change, CriteriaReplacedBecause,
};
use ou_model_hooks::probe_flags::{TELL_OWNERS_OF_GIVEN_MONITORS_JOB, TELL_OWNERS_OF_PROBES_JOB};
use ou_runtime::job_failures::one_failed;
use probes_news::{id_in, tell_owners_of_given_monitors, tell_whether_its_probes_check_it};
use rule_move::{
    monitors_made_meanwhile, point_auto_import_rule, RuleMove, MAX_MONITORS_PER_CHANGE,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use template_change_auth::{
    actor_can_read_template, left_out_or_failed, read_monitor_name_as_actor, CannotAct,
    TemplateChangeActor, MONITOR_UNREACHABLE_MESSAGE,
};
pub use template_end::DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE;
use template_end::{delete_unlinked_template, TemplateEnd};
use uuid::Uuid;
use without_probe::{tell_of_monitors_without_probe, TELL_OF_MONITORS_WITHOUT_PROBE_JOB_NAME};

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
/// How often a change looks for monitors its auto import rule made while it ran
/// (`MAX_AUTO_IMPORT_RULE_APPEND_ROUNDS`).
const MAX_RULE_APPEND_ROUNDS: u32 = 3;
/// A change of at most this many monitors saves how far it got after each of them, a larger one
/// every [`SAVED_EVERY`]: each save writes the lines of all monitors before it.
const SAVED_AFTER_EACH: usize = 25;
const SAVED_EVERY: Duration = Duration::from_secs(2);
/// What a link brings of its template: labels, custom fields, name, description and owners stay
/// the monitor's own.
const LINKED_TEMPLATE_FIELDS: [&str; 3] = [
    "monitorSteps",
    "monitoringInterval",
    "minimumProbeAgreement",
];
/// Why a sync leaves a monitor as it is (`MONITOR_NO_LONGER_LINKED`).
const MONITOR_NO_LONGER_LINKED: &str = "Not linked to the template any more.";
/// Why a monitor was not reached when the change failed (`MONITOR_NOT_REACHED_FAILED`).
pub(super) const MONITOR_NOT_REACHED_FAILED: &str = "The change stopped before it finished.";
/// Why an alert policy's change leaves a monitor as it is (`MONITOR_NO_LONGER_THE_POLICYS`).
const MONITOR_NO_LONGER_THE_POLICYS: &str =
    "Moved to another template or unlinked by someone since, so no longer the policy's.";
pub(super) const RUN_TEMPLATE_CHANGES_JOB_NAME: &str = "MonitorTemplate:RunTemplateChanges";
pub(super) const CHECK_PROBE_STATUS_JOB_NAME: &str = "ProbeStatusMonitor:CheckProbeStatus";
pub(super) const EVENT_PROBE_STATUS_CHANGED_OWNER: &str =
    "Send probe status changed notification when I am the owner of the probe";
/// The cache keys of the grace that probes get after OneUptime's own downtime.
pub const PROBE_GRACE_NAMESPACE: &str = "probe-connection-status";
pub(super) const PROBE_GRACE_MISSED_TICK_SECS: u64 = 120;
pub(super) const PROBE_GRACE_COOLDOWN_SECS: u64 = 10 * 60;

/// The jobs of these domains that Node's catalog does not have.
static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 7] = [
    tells_owners(NO_PROBE_CAN_CHECK_JOB_NAME),
    tells_owners(CRITERIA_NOT_JUDGED_JOB_NAME),
    tells_owners(NOT_OPENED_JOB_NAME),
    tells_owners(TELL_OWNERS_OF_PROBES_JOB),
    tells_owners(TELL_OWNERS_OF_GIVEN_MONITORS_JOB),
    tells_owners(TELL_OF_CONNECTION_JOB_NAME),
    tells_owners(TELL_OF_MONITORS_WITHOUT_PROBE_JOB_NAME),
];

/// A job that tells the owners of monitors about them, when something queues it.
const fn tells_owners(name: &'static str) -> JobSpec {
    JobSpec {
        name,
        domain: JobDomain::Monitor,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 300_000,
        allow_overlap: false,
        is_enterprise: false,
    }
}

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
    register_notice::<MonitorCheckNotice>(registry, deps);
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
            NOT_OPENED_JOB_NAME => say_what_was_not_opened(&self.deps, ctx).await?,
            CRITERIA_NOT_JUDGED_JOB_NAME => {
                say_which_criteria_are_not_judged(&self.deps, ctx).await?
            }
            TELL_OWNERS_OF_PROBES_JOB => tell_whether_its_probes_check_it(&self.deps, ctx).await?,
            TELL_OWNERS_OF_GIVEN_MONITORS_JOB => {
                tell_owners_of_given_monitors(&self.deps, ctx).await?
            }
            TELL_OF_CONNECTION_JOB_NAME => tell_of_connection(&self.deps, ctx).await?,
            TELL_OF_MONITORS_WITHOUT_PROBE_JOB_NAME => {
                tell_of_monitors_without_probe(&self.deps, ctx).await?
            }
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
        let (project_id, id) = (project_id.to_string(), change_id.to_string());
        match queue_template_change(&queue, &project_id, &id).await {
            Ok(()) => picked_up += 1,
            Err(error) => {
                tracing::error!(
                    error = %error,
                    "Monitor template change: could not queue change {change_id} again; the next sweep tries again."
                );
                one_failed("monitor template changes", &error);
            }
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

/// What of its template a change writes to a monitor.
#[derive(Debug, Clone)]
pub(super) struct BroughtSettings {
    /// The template's fields, as its sync routes name them.
    pub(super) fields: Vec<String>,
    pub(super) targets: Targets,
    /// A sync reaches the monitors that are on the template, and links none.
    pub(super) is_sync: bool,
}

impl BroughtSettings {
    /// What the settings of a change ask for: a sync, a link with the template's settings, or a
    /// link alone.
    pub(super) fn of(settings: &Value) -> Option<Self> {
        let Some(sync) = settings.get("sync").filter(|sync| sync.is_object()) else {
            let brings = settings.get("applyTemplateSettings") == Some(&Value::Bool(true));
            return brings.then(Self::of_a_link);
        };
        let fields = sync.get("fields").and_then(Value::as_array);
        let fields = fields.into_iter().flatten().filter_map(Value::as_str);
        let targets = if sync.get("keepOwnTargets") == Some(&Value::Bool(false)) {
            Targets::OfTheTemplate
        } else {
            Targets::OfTheMonitor
        };
        Some(Self {
            fields: fields.map(str::to_string).collect(),
            targets,
            is_sync: true,
        })
    }

    /// A monitor that comes to a template brings what it watches.
    pub(super) fn of_a_link() -> Self {
        Self {
            fields: LINKED_TEMPLATE_FIELDS.map(str::to_string).to_vec(),
            targets: Targets::OfTheMonitor,
            is_sync: false,
        }
    }
}

/// `MonitorTemplate:RunTemplateChanges` (`MonitorTemplateChangeRunner.runProjectChanges`): runs
/// the changes of a project one after another, the oldest first, until none waits. What was asked
/// for last is what stays.
pub(super) async fn run_template_changes(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let project_id = id_in(data, "projectId")?;
    let lock_name = format!("monitor-template-changes:{project_id}");
    let mut had_its_turn = HashSet::new();
    let mut processed = 0_u64;
    while !ctx.deadline.has_passed() {
        let next = next_template_change(&deps.pool, project_id, &had_its_turn).await?;
        let Some(change_id) = next else {
            break;
        };
        let lock = SharedLock::try_hold(&deps.pool, &lock_name).await;
        let Some(lock) = lock.map_err(failed)? else {
            // Whoever holds it looks for the next change after giving it back.
            break;
        };
        had_its_turn.insert(change_id);
        let result = execute_single_template_change(deps, change_id, &ctx.deadline).await;
        lock.release().await;
        processed += u64::from(result?);
    }
    Ok(processed)
}

/// The oldest change of a project that is not done, unless this job tried it already: another
/// server still runs that one, or the sweep takes it up later, and none may overtake it.
async fn next_template_change(
    pool: &PgPool,
    project_id: Uuid,
    had_its_turn: &HashSet<Uuid>,
) -> Result<Option<Uuid>, HandlerError> {
    let oldest: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "MonitorTemplateChange"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "status" IN ('Pending', 'Queued', 'Running')
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    Ok(oldest.filter(|id| !had_its_turn.contains(id)))
}

pub(super) async fn execute_single_template_change(
    deps: &ExecutorDeps,
    change_id: Uuid,
    deadline: &JobDeadline,
) -> Result<bool, HandlerError> {
    // One rollout of a change at a time, whichever process runs it (#16143).
    let name = format!("monitor-template-change:{change_id}");
    let Some(lock) = SharedLock::try_hold(&deps.pool, &name)
        .await
        .map_err(failed)?
    else {
        return Ok(false);
    };
    let result = run_claimed_template_change(deps, change_id, deadline).await;
    lock.release().await;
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
            template_end: None,
            rule_move: None,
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
    brings: Option<BroughtSettings>,
    clear_template_settings: bool,
    delete_template_when_done: bool,
    target_ids: Vec<String>,
    /// How many of `target_ids` were handed out to be changed.
    position: usize,
    rule_append_rounds: u32,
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
    fn is_sync(&self) -> bool {
        self.brings.as_ref().is_some_and(|brings| brings.is_sync)
    }

    fn has_moved_every_monitor(&self) -> bool {
        let is_on_it = |line: &&Value| {
            let outcome = line.get("outcome").and_then(Value::as_str);
            matches!(outcome, Some("changed" | "unchanged"))
        };
        self.lines.iter().filter(is_on_it).count() >= self.target_ids.len()
    }

    /// The next monitor to change. After the last one come those that the auto import rule of
    /// the change made meanwhile, so that none is left behind when the rule is moved.
    async fn next_monitor(
        &mut self,
        deps: &ExecutorDeps,
        actor: &TemplateChangeActor,
    ) -> Result<Option<String>, HandlerError> {
        if self.position == self.target_ids.len() {
            self.add_monitors_made_meanwhile(deps, actor).await?;
        }
        let next = self.target_ids.get(self.position).cloned();
        self.position += usize::from(next.is_some());
        Ok(next)
    }

    async fn add_monitors_made_meanwhile(
        &mut self,
        deps: &ExecutorDeps,
        actor: &TemplateChangeActor,
    ) -> Result<(), HandlerError> {
        let (Some(rule_id), Some(template_id)) = (self.auto_import_rule_id, self.template_id)
        else {
            return Ok(());
        };
        if self.stopped || self.kind != "link" || self.rule_append_rounds >= MAX_RULE_APPEND_ROUNDS
        {
            return Ok(());
        }
        self.rule_append_rounds += 1;
        let made = monitors_made_meanwhile(
            deps,
            actor,
            (self.project_id, rule_id),
            template_id,
            &self.target_ids,
        )
        .await?;
        if made.is_empty() || self.target_ids.len() + made.len() > MAX_MONITORS_PER_CHANGE {
            return Ok(());
        }
        self.target_ids.extend(made);
        // Kept, so a run that goes on after this one knows them.
        sqlx::query(
            r#"UPDATE "MonitorTemplateChange" SET "monitorIds" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(self.change_id)
        .bind(json!(self.target_ids))
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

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
                template_end: None,
                rule_move: None,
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
                 OR ("status" = 'Running'
                     AND (COALESCE("resumeCount", 0) > 0 OR "stopRequestedAt" IS NOT NULL))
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
        brings: BroughtSettings::of(&settings),
        clear_template_settings,
        delete_template_when_done,
        target_ids,
        position: 0,
        rule_append_rounds: 0,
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
        Err(CannotAct::Refused(reason)) => {
            run.fail(&deps.pool, MONITOR_NOT_REACHED_FAILED, reason)
                .await?;
            return Ok(true);
        }
        Err(CannotAct::NotRead(error)) => return Err(error),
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
            .filter(|name| !name.is_empty() && !run.is_sync())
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

    let mut saved_at = Instant::now();

    while let Some(mid) = run.next_monitor(deps, &actor).await? {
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
                    "reason": MONITOR_NOT_REACHED_STOPPED,
                }));
            }
            continue;
        }

        match actor.refresh_if_due(deps).await {
            Ok(()) => {}
            Err(CannotAct::Refused(reason)) => {
                run.fail(&deps.pool, MONITOR_NOT_REACHED_FAILED, reason)
                    .await?;
                return Ok(true);
            }
            Err(CannotAct::NotRead(error)) => {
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
                return Err(error);
            }
        }

        let (line, inc_res, alert_res) = process_single_monitor_in_template_change(
            deps,
            &actor,
            &TemplateMonitorChangeInput {
                project_id: run.project_id,
                monitor_id_str: &mid,
                kind: &run.kind,
                target_template_id: run.template_id,
                template: loaded_template.as_ref(),
                template_name: &effective_template_name,
                brings: run.brings.as_ref(),
                clear_template_settings: run.clear_template_settings,
                alert_policy_id: run.alert_policy_id,
            },
        )
        .await;
        run.processed_ids.insert(mid.to_ascii_lowercase());
        run.lines.push(line);
        run.resolved_incidents = run.resolved_incidents.saturating_add(inc_res);
        run.resolved_alerts = run.resolved_alerts.saturating_add(alert_res);

        if run.target_ids.len() <= SAVED_AFTER_EACH || saved_at.elapsed() >= SAVED_EVERY {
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
            saved_at = Instant::now();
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

    let mut template_end: Option<TemplateEnd> = None;
    let mut rule_move: Option<RuleMove> = None;

    if let Some(tid) = run.template_id {
        let deletes_template = run.delete_template_when_done && run.kind == "unlink";
        let moved_rule = run.auto_import_rule_id.filter(|_| run.kind == "link");
        if deletes_template || moved_rule.is_some() {
            // Kept first: when what follows cannot be read, the change goes on from here later.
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
        if deletes_template {
            template_end = Some(delete_unlinked_template(deps, &actor, run.project_id, tid).await?);
        }
        if let Some(rule_id) = moved_rule {
            rule_move =
                Some(point_auto_import_rule(deps, &actor, run.project_id, rule_id, tid).await?);
        }
    }

    if let Some(template_id) = run.template_id.filter(|_| run.is_sync()) {
        if run.has_moved_every_monitor() {
            stamp_policies_of_synced_template(&deps.pool, &run, template_id).await;
        }
    }

    if let (Some(policy_id), Some(template_id)) = (run.alert_policy_id, run.template_id) {
        // Every monitor of the policy moved, none left out: its fleet runs the template it names.
        if run.has_moved_every_monitor() {
            let stamped = stamp_policies_on_template(
                &deps.pool,
                run.project_id,
                template_id,
                Some(policy_id),
            );
            if let Err(error) = stamped.await {
                tracing::error!(%policy_id, %error, "could not say that a policy's monitors moved");
            }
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
            template_end: template_end.as_ref(),
            rule_move: rule_move.as_ref(),
            error_message: None,
            mark_completed: true,
        },
    )
    .await?;

    Ok(true)
}

/// Says on the alert policies of a template that their monitors run it as it is now, once a sync
/// reached every monitor that is on it. What was asked for is done by then, so a failure is only
/// logged.
async fn stamp_policies_of_synced_template(
    pool: &PgPool,
    run: &ClaimedTemplateChange,
    template_id: Uuid,
) {
    let synced = run.target_ids.iter();
    let synced: Vec<Uuid> = synced.filter_map(|id| Uuid::parse_str(id).ok()).collect();
    let is_left_out: Result<bool, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "Monitor"
               WHERE "monitorTemplateId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                 AND NOT "_id" = ANY($3))"#,
    )
    .bind(template_id)
    .bind(run.project_id)
    .bind(synced)
    .fetch_one(pool)
    .await;
    let stamped = match is_left_out {
        Ok(true) => return,
        Ok(false) => stamp_policies_on_template(pool, run.project_id, template_id, None).await,
        Err(error) => Err(error),
    };
    if let Err(error) = stamped {
        tracing::warn!(%template_id, %error, "could not say that a template's policies are synced");
    }
}

pub(super) async fn load_monitor_template_for_worker(
    pool: &PgPool,
    project_id: Uuid,
    template_id: Uuid,
) -> Result<Option<LoadedTemplate>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "templateName", "monitorType", "monitorSteps",
                  "monitoringInterval", "minimumProbeAgreement", "customFields",
                  ARRAY(SELECT "labelId" FROM "MonitorTemplateLabel"
                        WHERE "monitorTemplateId" = "MonitorTemplate"."_id"
                        ORDER BY "labelId") AS "labelIds"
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
        label_ids: row.try_get("labelIds")?,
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
    current_probe_agreement: Option<i32>,
    current_custom_fields: Option<Value>,
    current_label_ids: Vec<Uuid>,
    auto_dev_id: Option<String>,
}

/// The line of a monitor that was not written, and why.
fn unwritten(mon: &LoadedMonitorForTemplate, outcome: &str, reason: &str) -> (Value, u64, u64) {
    let line = json!({
        "monitorId": mon.monitor_id_str,
        "monitorName": mon.monitor_name,
        "outcome": outcome,
        "reason": reason,
    });
    (line, 0, 0)
}

fn unchanged(mon: &LoadedMonitorForTemplate) -> (Value, u64, u64) {
    let line = json!({
        "monitorId": mon.monitor_id_str,
        "monitorName": mon.monitor_name,
        "outcome": "unchanged",
    });
    (line, 0, 0)
}

/// Writes one monitor of the change. Its own hooks know what the write is part of: they resolve
/// what the criteria it loses had opened, which is counted here. A policy's change writes it only
/// while it is the policy's still.
async fn write_monitor_of_change(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    mon: &LoadedMonitorForTemplate,
    (because, template_name): (CriteriaReplacedBecause, &str),
    alert_policy_id: Option<Uuid>,
    patch: Map<String, Value>,
) -> (Value, u64, u64) {
    let Some(monitor_table) = find_table("Monitor") else {
        return unwritten(mon, "failed", "Monitor table missing from schema.");
    };
    let mut query = Map::from_iter([("_id".to_string(), json!(mon.monitor_id))]);
    if let Some(policy_id) = alert_policy_id {
        query.insert("networkAlertPolicyId".to_string(), json!(policy_id));
    }
    let write = deps
        .service
        .update_one_by(monitor_table, query, patch, actor.props());
    let (written, resolved) = within_criteria_change(because, template_name, write).await;
    match written {
        Ok(0) => {
            let reason = if alert_policy_id.is_some() {
                MONITOR_NO_LONGER_THE_POLICYS
            } else {
                MONITOR_UNREACHABLE_MESSAGE
            };
            let name = read_monitor_name_as_actor(deps, actor, mon.monitor_id).await;
            let line = skipped_monitor_line(&mon.monitor_id_str, name, reason);
            (line, 0, 0)
        }
        Ok(_) => {
            let line = json!({
                "monitorId": mon.monitor_id_str,
                "monitorName": mon.monitor_name,
                "outcome": "changed",
            });
            (line, resolved.incidents, resolved.alerts)
        }
        Err(err) => {
            let (outcome, reason) = left_out_or_failed(&err);
            unwritten(mon, outcome, &reason)
        }
    }
}

/// What of `tpl` a change writes to a monitor, or why it writes nothing. A template that names no
/// steps or no interval leaves the monitor its own; one that names no probe agreement says that
/// all probes must agree. A sync leaves out what the monitor has already.
fn patch_of_template(
    tpl: &LoadedTemplate,
    mon: &LoadedMonitorForTemplate,
    brings: &BroughtSettings,
) -> Result<Map<String, Value>, String> {
    let writes = |differs: bool| differs || !brings.is_sync;
    let mut patch = Map::new();
    for field in &brings.fields {
        let given = match (field.as_str(), &tpl.monitor_steps) {
            ("monitorSteps", Some(tpl_steps)) => {
                let effective_type = if !tpl.monitor_type.trim().is_empty() {
                    tpl.monitor_type.as_str()
                } else {
                    mon.monitor_type.as_str()
                };
                let current = mon.current_steps.as_ref();
                let given = worker_build_synced_steps(
                    effective_type,
                    tpl_steps,
                    current,
                    mon.auto_dev_id.as_deref(),
                    brings.targets,
                )?;
                writes(steps_differ(given.clone(), current)).then_some(given)
            }
            ("monitoringInterval", _) => {
                let given = tpl.monitoring_interval.as_deref();
                let differs = intervals_differ(given, mon.current_interval.as_deref());
                given.filter(|_| writes(differs)).map(Value::from)
            }
            ("minimumProbeAgreement", _) => {
                let differs = tpl.minimum_probe_agreement != mon.current_probe_agreement;
                writes(differs).then(|| json!(tpl.minimum_probe_agreement))
            }
            ("labels", _) => {
                let differs = tpl.label_ids != mon.current_label_ids;
                writes(differs).then(|| json!(tpl.label_ids))
            }
            ("customFields", _)
                if has_template_custom_field_defaults(tpl.custom_fields.as_ref()) =>
            {
                let current = mon.current_custom_fields.as_ref();
                let given = overlay_template_custom_fields(current, tpl.custom_fields.as_ref());
                given.filter(|given| writes(Some(given) != current))
            }
            _ => None,
        };
        if let Some(given) = given {
            patch.insert(field.clone(), given);
        }
    }
    Ok(patch)
}

/// Links a monitor to a template (`MonitorTemplateService.linkMonitorOnce`), with what the change
/// brings of the template's settings, or syncs one that is on it.
async fn apply_link_template_to_monitor(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    mon: LoadedMonitorForTemplate,
    template: Option<&LoadedTemplate>,
    brings: Option<&BroughtSettings>,
    alert_policy_id: Option<Uuid>,
) -> (Value, u64, u64) {
    let Some(tpl) = template else {
        return unwritten(&mon, "failed", "This monitor template was not found.");
    };
    if !tpl.monitor_type.is_empty()
        && !mon.monitor_type.is_empty()
        && !tpl.monitor_type.eq_ignore_ascii_case(&mon.monitor_type)
    {
        let reason = format!(
            "This monitor's type is {}, and this template's type is {}. Only monitors of the template's type can be linked to it.",
            mon.monitor_type, tpl.monitor_type
        );
        return unwritten(&mon, "skipped", &reason);
    }
    let is_linked_already = mon.current_template_id == Some(tpl.id);
    if !is_linked_already && brings.is_some_and(|brings| brings.is_sync) {
        return unwritten(&mon, "skipped", MONITOR_NO_LONGER_LINKED);
    }
    let mut patch = match brings.map(|brings| patch_of_template(tpl, &mon, brings)) {
        Some(Ok(patch)) => patch,
        Some(Err(reason)) => return unwritten(&mon, "skipped", &reason),
        None => Map::new(),
    };
    if !is_linked_already {
        patch.insert("monitorTemplateId".to_string(), json!(tpl.id));
    }
    if patch.is_empty() {
        return unchanged(&mon);
    }
    let because = if is_linked_already {
        CriteriaReplacedBecause::SyncedFromTemplate
    } else {
        CriteriaReplacedBecause::LinkedToTemplate
    };
    let change = (because, tpl.name.as_str());
    write_monitor_of_change(deps, actor, &mon, change, alert_policy_id, patch).await
}

async fn apply_unlink_template_from_monitor(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    mon: LoadedMonitorForTemplate,
    target_template_id: Option<Uuid>,
    template_name: &str,
    clear_template_settings: bool,
) -> (Value, u64, u64) {
    let linked_to = match (target_template_id, mon.current_template_id) {
        (Some(wanted), Some(actual)) if wanted != actual => {
            let reason = "This monitor is linked to a different template.";
            return unwritten(&mon, "skipped", reason);
        }
        (_, None) => return unchanged(&mon),
        (_, Some(actual)) => actual,
    };

    let mut patch = Map::from_iter([("monitorTemplateId".to_string(), Value::Null)]);
    let mut effective_name = template_name.to_string();
    if clear_template_settings {
        if let Some(steps) = mon.current_steps.as_ref() {
            if worker_has_monitor_criteria(Some(steps)) {
                patch.insert(
                    "monitorSteps".to_string(),
                    worker_clear_monitor_criteria(steps),
                );
                if effective_name.is_empty() {
                    effective_name = read_template_name(&deps.pool, linked_to).await;
                }
            }
        }
    }
    let change = (
        CriteriaReplacedBecause::ClearedOnUnlink,
        effective_name.as_str(),
    );
    write_monitor_of_change(deps, actor, &mon, change, None, patch).await
}

/// A template's name, for what is said of the records its criteria leave.
async fn read_template_name(pool: &PgPool, template_id: Uuid) -> String {
    sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "templateName" FROM "MonitorTemplate" WHERE "_id" = $1"#,
    )
    .bind(template_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or_default()
}

pub(super) struct TemplateMonitorChangeInput<'a> {
    pub(super) project_id: Uuid,
    pub(super) monitor_id_str: &'a str,
    pub(super) kind: &'a str,
    pub(super) target_template_id: Option<Uuid>,
    pub(super) template: Option<&'a LoadedTemplate>,
    pub(super) template_name: &'a str,
    pub(super) brings: Option<&'a BroughtSettings>,
    pub(super) clear_template_settings: bool,
    /// The alert policy whose monitors the change moves.
    pub(super) alert_policy_id: Option<Uuid>,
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
        brings,
        clear_template_settings,
        alert_policy_id,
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
                let (outcome, reason) = left_out_or_failed(&err);
                let mut obj = Map::new();
                obj.insert(
                    "monitorId".to_string(),
                    Value::String(monitor_id_str.to_string()),
                );
                if let Some(name) = visible_name {
                    obj.insert("monitorName".to_string(), Value::String(name));
                }
                obj.insert("outcome".to_string(), Value::String(outcome.to_string()));
                obj.insert("reason".to_string(), Value::String(reason));
                return (Value::Object(obj), 0, 0);
            }
        }
    }

    let mon_row = match sqlx::query(
        r#"SELECT "_id", "name", "monitorType", "monitorTemplateId", "monitorSteps",
                  "monitoringInterval", "minimumProbeAgreement", "customFields",
                  "autoProvisionedNetworkDeviceId", "networkAlertPolicyId",
                  ARRAY(SELECT "labelId" FROM "MonitorLabel"
                        WHERE "monitorId" = "Monitor"."_id" ORDER BY "labelId") AS "labelIds"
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
            let (outcome, reason) = left_out_or_failed(&DbError::Database(err.to_string()));
            return (
                json!({
                    "monitorId": monitor_id_str,
                    "outcome": outcome,
                    "reason": reason,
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
        current_interval: mon_row.try_get("monitoringInterval").ok().flatten(),
        current_probe_agreement: mon_row.try_get("minimumProbeAgreement").ok().flatten(),
        current_custom_fields: mon_row.try_get("customFields").ok().flatten(),
        current_label_ids: mon_row.try_get("labelIds").unwrap_or_default(),
        auto_dev_id: mon_row
            .try_get::<Option<Uuid>, _>("autoProvisionedNetworkDeviceId")
            .ok()
            .flatten()
            .map(|u| u.to_string()),
    };
    if alert_policy_id.is_some() {
        let owner = mon_row.try_get::<Option<Uuid>, _>("networkAlertPolicyId");
        if owner.is_ok_and(|owner| owner != alert_policy_id) {
            return unwritten(&mon, "skipped", MONITOR_NO_LONGER_THE_POLICYS);
        }
    }

    if kind == "link" {
        apply_link_template_to_monitor(deps, actor, mon, template, brings, alert_policy_id).await
    } else {
        apply_unlink_template_from_monitor(
            deps,
            actor,
            mon,
            target_template_id,
            template_name,
            clear_template_settings,
        )
        .await
    }
}

struct TemplateChangePersistState<'a> {
    change_id: Uuid,
    status: &'a str,
    target_ids: &'a [String],
    lines: &'a [Value],
    resolved_incidents: u64,
    resolved_alerts: u64,
    template_end: Option<&'a TemplateEnd>,
    rule_move: Option<&'a RuleMove>,
    error_message: Option<&'a str>,
    mark_completed: bool,
}

async fn persist_template_change_state(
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
        template_end,
        rule_move,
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
    results_obj.insert("isTemplateDeleted".to_string(), json!(false));
    results_obj.extend(template_end.map(TemplateEnd::as_result));
    results_obj.extend(rule_move.map(RuleMove::as_result));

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
