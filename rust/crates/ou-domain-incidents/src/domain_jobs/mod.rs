//! Domain worker job executors registered by [`crate::register_executors`] (`#14418`, `#14419`, `#14420`).
//!
//! Overrides the 11 incident/alert/episode/SLA/maintenance/reminder jobs in `ou-workers` with
//! full domain-hook fidelity:
//! - `AlertEpisode:AutoResolve` & `IncidentEpisode:AutoResolve` (order-based states, `PgService`
//!   timeline creation, status page subscriber notifications, per-episode error isolation).
//! - `AlertEpisode:ResolveInactiveEpisodes` & `IncidentEpisode:ResolveInactiveEpisodes`
//!   (order-based open check, PG advisory lock + activity re-check, `PgService` timeline cascade).
//! - `AlertIncidentRule:DeclareIncidentsWhenWaitIsUp` (order-based open check, full rule engine).
//! - `IncidentSla:CheckSlaBreaches` & `IncidentSla:SendNoteReminders` (order-based resolved skip,
//!   `PgService` note creation so public note approval policies & subscriber notifications apply).
//! - `ScheduledMaintenance:ScheduleRecurringEvents` (DST-safe calendar intervals, full relation
//!   copying, `PgService::create_with` so hooks/rules/reminders run).
//! - `IncidentOwner:SendUnresolvedReminderNotification`,
//!   `AlertOwner:SendUnresolvedReminderNotification`,
//!   `ScheduledMaintenanceOwner:SendUnresolvedReminderNotification`
//!   ([`crate::owner_reminders`]).
//!
//! And runs four of its own: monitors that nothing pauses any more are checked again, and those of
//! a maintenance event in progress are paused ([`give_back_monitors_nothing_pauses`],
//! [`hold_monitors_of_events_in_progress`]), a record that is in another state than its timeline
//! says is put right ([`put_states_right`]), an incident's owners are told of an SLA deadline it
//! missed ([`sla_breach_notice`]), and the next reminders of a project's open records are worked
//! out again after a change of its reminder rules ([`crate::next_reminders`]).

use crate::hooks::put_states_right;
use crate::maintenance_schedule::MaintenanceTemplateSchedule;
use crate::monitor_pause::{
    give_back_monitors_nothing_pauses, hold_monitors_of_events_in_progress,
};
use crate::next_reminders::{work_out_next_reminders, WORK_OUT_NEXT_REMINDERS_JOB};
use crate::owner_reminders::send_unresolved_reminders;
use crate::rules::{
    episode_grouping_lock, episode_membership_lock, evaluate_alert_incident_rules,
    load_state_definitions, on_incident_state_changed_sla, AlertIncidentRuleResult,
    ReminderRecordKind, RuleLocks,
};
use crate::sla::{IncidentSlaBreachType, IncidentSlaEngine, IncidentSlaRecord, IncidentSlaStatus};
use crate::sla_breach_notice::{self, MissedDeadline, SlaBreachType, TELL_OWNERS_OF_BREACH_JOB};
use crate::sla_note_reminder;
use crate::state::{is_acknowledged_among, is_resolved_among, StateDefinition};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, InteractionProps};
use ou_model_hooks::DashboardUrl;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::{failed, root, ExecutorDeps};
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

mod episodes;
mod recurring_maintenance;

pub(crate) use episodes::acknowledge_episodes_of;
pub use episodes::{auto_resolve_episodes, resolve_inactive_episodes};
pub use recurring_maintenance::schedule_recurring_maintenance_events;
const PAGE_SIZE: i64 = 200;

/// Job names owned and overridden by `ou-domain-incidents`.
pub const OVERRIDDEN_JOBS: [&str; 11] = [
    "AlertEpisode:AutoResolve",
    "IncidentEpisode:AutoResolve",
    "AlertEpisode:ResolveInactiveEpisodes",
    "IncidentEpisode:ResolveInactiveEpisodes",
    "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp",
    "IncidentSla:CheckSlaBreaches",
    "IncidentSla:SendNoteReminders",
    "ScheduledMaintenance:ScheduleRecurringEvents",
    "IncidentOwner:SendUnresolvedReminderNotification",
    "AlertOwner:SendUnresolvedReminderNotification",
    "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification",
];

/// Pauses those of a maintenance event in progress, too.
const GIVE_BACK_MONITORS_JOB: &str = "Monitor:GiveBackMonitorsNothingPauses";
/// Of alerts, episodes and maintenance events, too.
const PUT_STATES_RIGHT_JOB: &str = "Incident:KeepCurrentStateConsistent";

/// The jobs of this crate that Node's catalog does not have.
static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 4] = [
    JobSpec {
        name: GIVE_BACK_MONITORS_JOB,
        domain: JobDomain::Monitor,
        kind: JobKind::ScheduledCron {
            schedule: "*/5 * * * *",
            dev_schedule: None,
            run_on_startup: true,
        },
        queue: QueueName::Worker,
        timeout_ms: 300_000,
        allow_overlap: false,
        is_enterprise: false,
    },
    JobSpec {
        name: PUT_STATES_RIGHT_JOB,
        domain: JobDomain::Incident,
        kind: JobKind::ScheduledCron {
            schedule: "0 8 * * *",
            dev_schedule: None,
            run_on_startup: true,
        },
        queue: QueueName::Worker,
        timeout_ms: 1_800_000,
        allow_overlap: false,
        is_enterprise: false,
    },
    JobSpec {
        name: TELL_OWNERS_OF_BREACH_JOB,
        domain: JobDomain::IncidentSla,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 300_000,
        allow_overlap: false,
        is_enterprise: false,
    },
    // Of alerts and maintenance events, too.
    JobSpec {
        name: WORK_OUT_NEXT_REMINDERS_JOB,
        domain: JobDomain::Incident,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 300_000,
        allow_overlap: false,
        is_enterprise: false,
    },
];

/// Registers all domain worker job overrides onto `registry`, and the jobs Node did not have.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(IncidentsDomainJobsExecutor { deps: deps.clone() });
    let own = JOBS_NODE_DID_NOT_HAVE.iter().map(|job| job.name);
    for job in OVERRIDDEN_JOBS.into_iter().chain(own) {
        registry.register_job(job, Arc::clone(&executor));
    }
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

#[derive(Debug, Clone)]
struct IncidentsDomainJobsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for IncidentsDomainJobsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            "AlertEpisode:AutoResolve" => {
                auto_resolve_episodes(&self.deps, &ctx.deadline, false).await?
            }
            "IncidentEpisode:AutoResolve" => {
                auto_resolve_episodes(&self.deps, &ctx.deadline, true).await?
            }
            "AlertEpisode:ResolveInactiveEpisodes" => {
                resolve_inactive_episodes(&self.deps, &ctx.deadline, false).await?
            }
            "IncidentEpisode:ResolveInactiveEpisodes" => {
                resolve_inactive_episodes(&self.deps, &ctx.deadline, true).await?
            }
            "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp" => {
                declare_incidents_when_wait_is_up(&self.deps, &ctx.deadline).await?
            }
            "IncidentSla:CheckSlaBreaches" => check_sla_breaches(&self.deps, &ctx.deadline).await?,
            "IncidentSla:SendNoteReminders" => {
                send_sla_note_reminders(&self.deps, &ctx.deadline).await?
            }
            "ScheduledMaintenance:ScheduleRecurringEvents" => {
                schedule_recurring_maintenance_events(&self.deps, &ctx.deadline).await?
            }
            "IncidentOwner:SendUnresolvedReminderNotification" => {
                send_unresolved_reminders(&self.deps, &ctx.deadline, ReminderRecordKind::Incident)
                    .await?
            }
            "AlertOwner:SendUnresolvedReminderNotification" => {
                send_unresolved_reminders(&self.deps, &ctx.deadline, ReminderRecordKind::Alert)
                    .await?
            }
            "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification" => {
                send_unresolved_reminders(
                    &self.deps,
                    &ctx.deadline,
                    ReminderRecordKind::ScheduledMaintenance,
                )
                .await?
            }
            GIVE_BACK_MONITORS_JOB => {
                let ExecutorDeps { service, pool, .. } = &self.deps;
                let given_back =
                    give_back_monitors_nothing_pauses(service, pool, &ctx.deadline).await;
                let held = hold_monitors_of_events_in_progress(service, pool, &ctx.deadline).await;
                given_back.map_err(failed)? + held.map_err(failed)?
            }
            PUT_STATES_RIGHT_JOB => {
                put_states_right(&self.deps.service, &self.deps.pool, &ctx.deadline).await?
            }
            TELL_OWNERS_OF_BREACH_JOB => {
                sla_breach_notice::tell_owners(&self.deps, &ctx.payload).await?
            }
            WORK_OUT_NEXT_REMINDERS_JOB => work_out_next_reminders(&self.deps.pool, ctx).await?,
            other => {
                return Err(HandlerError::Failed(format!(
                    "IncidentsDomainJobsExecutor received unexpected job {other}"
                )));
            }
        };

        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{}: processed {count} records", spec.name),
        })
    }
}

// ============================================================================
// 3. AlertIncidentRule:DeclareIncidentsWhenWaitIsUp (`#14419` Finding 4)
// ============================================================================

/// Evaluates waiting alerts whose `nextIncidentRuleCheckAt <= NOW()` through
/// [`evaluate_alert_incident_rules`], isolating per-alert errors.
pub async fn declare_incidents_when_wait_is_up(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let dashboard_url = DashboardUrl::from_env(&deps.env);
    let mut after_id: Option<Uuid> = None;
    let mut processed = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "projectId"
               FROM "Alert"
               WHERE "deletedAt" IS NULL
                 AND "nextIncidentRuleCheckAt" IS NOT NULL
                 AND "nextIncidentRuleCheckAt" <= $1
                 AND ($2::uuid IS NULL OR "_id" > $2)
               ORDER BY "_id" ASC
               LIMIT $3"#,
        )
        .bind(now)
        .bind(after_id)
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for (alert_id, project_id) in &rows {
            after_id = Some(*alert_id);
            if deadline.has_passed() {
                break;
            }
            match evaluate_alert_incident_rules(
                &deps.pool,
                &deps.service,
                deps.service.encryption_secret(),
                &dashboard_url,
                *project_id,
                *alert_id,
                now,
            )
            .await
            {
                Ok(
                    AlertIncidentRuleResult::DeclaredIncident(_)
                    | AlertIncidentRuleResult::LinkedToExistingIncident(_),
                ) => processed = processed.saturating_add(1),
                Ok(_) => {}
                Err(err) => {
                    tracing::error!(
                        alert_id = %alert_id,
                        project_id = %project_id,
                        error = %err,
                        "AlertIncidentRule evaluation failed for waiting alert; continuing"
                    );
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(processed)
}

// ============================================================================
// 4. IncidentSla:CheckSlaBreaches & SendNoteReminders (`#14419` Finding 5)
// ============================================================================

fn parse_sla_status(raw: &str) -> IncidentSlaStatus {
    match raw {
        "At Risk" => IncidentSlaStatus::AtRisk,
        "Response Breached" => IncidentSlaStatus::ResponseBreached,
        "Resolution Breached" => IncidentSlaStatus::ResolutionBreached,
        "Met" => IncidentSlaStatus::Met,
        _ => IncidentSlaStatus::OnTrack,
    }
}

fn sla_status_str(status: IncidentSlaStatus) -> &'static str {
    match status {
        IncidentSlaStatus::OnTrack => "On Track",
        IncidentSlaStatus::AtRisk => "At Risk",
        IncidentSlaStatus::ResponseBreached => "Response Breached",
        IncidentSlaStatus::ResolutionBreached => "Resolution Breached",
        IncidentSlaStatus::Met => "Met",
    }
}

/// How old a missed resolution deadline may be for an SLA whose response was late as well.
///
/// The versions before this one looked no more at such an SLA, so an installation can hold
/// incidents whose deadline passed weeks before its update. They show it; their owners are not
/// called about all of them in the update's first minute.
const LATE_RESOLUTION_IS_NEWS_FOR: ChronoDuration = ChronoDuration::hours(24);

/// Moves an SLA on from the status it was read in, and queues the notice of the deadline it
/// `missed` in the same transaction: the incident shows it at once, and its owners are told
/// whatever happens to the server next. `false` when another run was first, or it was resolved.
async fn move_sla_on(
    deps: &ExecutorDeps,
    sla_id: Uuid,
    (from, to): (&str, &str),
    missed: Option<MissedDeadline>,
) -> Result<bool, sqlx::Error> {
    let mut tx = deps.pool.begin().await?;
    let moved = sqlx::query(
        r#"UPDATE "IncidentSla"
           SET "status" = $3, "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = $2 AND "resolvedAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(sla_id)
    .bind(from)
    .bind(to)
    .execute(&mut *tx)
    .await?;
    if moved.rows_affected() == 0 {
        return Ok(false);
    }
    if let Some(missed) = missed {
        missed.job().queue_on(&mut tx).await?;
    }
    tx.commit().await?;
    deps.service
        .announce_update("IncidentSla", &[sla_id], &["status"])
        .await;
    Ok(true)
}

/// Scans open `IncidentSla` rows for at-risk / response breach / resolution breach,
/// auto-closing any SLA whose incident is already in a resolved-or-later state (by order),
/// noting the answer of one whose incident is acknowledged, and having the incident's owners told
/// on breach, with per-SLA error isolation.
pub async fn check_sla_breaches(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut after_id: Option<Uuid> = None;
    let mut updated = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT s."_id", s."projectId", s."incidentId", s."incidentSlaRuleId",
                      s."slaStartedAt", s."responseDeadline", s."resolutionDeadline",
                      s."respondedAt", s."resolvedAt", s."status",
                      i."currentIncidentStateId", r."atRiskThresholdInPercentage"
               FROM "IncidentSla" s
               JOIN "Incident" i ON i."_id" = s."incidentId" AND i."deletedAt" IS NULL
               LEFT JOIN "IncidentSlaRule" r ON r."_id" = s."incidentSlaRuleId" AND r."deletedAt" IS NULL
               WHERE s."deletedAt" IS NULL AND s."resolvedAt" IS NULL
                 AND s."status" NOT IN ('Met', 'Resolution Breached')
                 AND ($1::uuid IS NULL OR s."_id" > $1)
               ORDER BY s."_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let sla_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(sla_id);
            if deadline.has_passed() {
                break;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
            let rule_id: Option<Uuid> = row.try_get("incidentSlaRuleId").ok().flatten();
            let cur_state_id: Option<Uuid> = row.try_get("currentIncidentStateId").ok().flatten();
            let sla_started_at: DateTime<Utc> = row.try_get("slaStartedAt").unwrap_or(now);
            let response_deadline: Option<DateTime<Utc>> =
                row.try_get("responseDeadline").ok().flatten();
            let resolution_deadline: Option<DateTime<Utc>> =
                row.try_get("resolutionDeadline").ok().flatten();
            let responded_at: Option<DateTime<Utc>> = row.try_get("respondedAt").ok().flatten();
            let resolved_at: Option<DateTime<Utc>> = row.try_get("resolvedAt").ok().flatten();
            let status_raw: String = row
                .try_get("status")
                .unwrap_or_else(|_| "On Track".to_string());
            let at_risk_pct: Option<i32> =
                row.try_get("atRiskThresholdInPercentage").ok().flatten();

            let res: Result<bool, String> = async {
                let states = load_state_definitions(&deps.pool, "IncidentState", project_id)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(sid) = cur_state_id {
                    // An SLA that says otherwise than its incident is behind it, and has missed
                    // nothing yet.
                    let state = sid.to_string();
                    if is_resolved_among(&states, &state)
                        || (responded_at.is_none() && is_acknowledged_among(&states, &state))
                    {
                        on_incident_state_changed_sla(
                            &deps.pool,
                            project_id,
                            incident_id,
                            sid,
                            now,
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                        return Ok(true);
                    }
                }

                let sla_rec = IncidentSlaRecord {
                    id: sla_id.to_string(),
                    project_id: project_id.to_string(),
                    incident_id: incident_id.to_string(),
                    incident_sla_rule_id: rule_id.map(|u| u.to_string()).unwrap_or_default(),
                    sla_started_at,
                    response_deadline,
                    resolution_deadline,
                    responded_at,
                    resolved_at,
                    status: parse_sla_status(&status_raw),
                    last_internal_note_reminder_sent_at: None,
                    last_public_note_reminder_sent_at: None,
                    deleted_at: None,
                };

                let Some(check) =
                    IncidentSlaEngine::evaluate_breach_check(&sla_rec, at_risk_pct, now)
                else {
                    return Ok(false);
                };

                // Each breach is told of, as Node's job told of it: the response deadline's, then
                // the resolution deadline's (`sendBreachNotification`).
                let is_old_news = sla_rec.status == IncidentSlaStatus::ResponseBreached
                    && resolution_deadline
                        .is_some_and(|deadline| now - deadline > LATE_RESOLUTION_IS_NEWS_FOR);
                let to_tell = check.breach_type.filter(|_| !is_old_news);
                let missed = to_tell.map(|breach_type| {
                    let (breach_type, deadline) = match breach_type {
                        IncidentSlaBreachType::Response => {
                            (SlaBreachType::Response, response_deadline)
                        }
                        IncidentSlaBreachType::Resolution => {
                            (SlaBreachType::Resolution, resolution_deadline)
                        }
                    };
                    MissedDeadline {
                        incident_sla_id: sla_id,
                        breach_type,
                        deadline,
                        found_at: now,
                    }
                });
                let new_status = sla_status_str(check.new_status);
                move_sla_on(deps, sla_id, (&status_raw, new_status), missed)
                    .await
                    .map_err(|e| e.to_string())
            }
            .await;

            match res {
                Ok(true) => updated = updated.saturating_add(1),
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        sla_id = %sla_id,
                        incident_id = %incident_id,
                        error = %err,
                        "CheckSlaBreaches failed for SLA; continuing"
                    );
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(updated)
}

/// Posts periodic internal and public SLA note reminders through `deps.service.create` so
/// public note approval policies, feed entries, and status page subscriber notifications execute
/// cleanly. Skips resolved incidents (by state order) and skips public reminders on private
/// incidents, with per-SLA error isolation. Each note is the rule's template, or Node's, with
/// its placeholders filled (`sla_note_reminder`); its owners are not told of it, and a public
/// one tells subscribers as its incident says, as in Node.
pub async fn send_sla_note_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut after_id: Option<Uuid> = None;
    let mut sent = 0u64;

    let internal_tbl = find_table("IncidentInternalNote")
        .ok_or_else(|| HandlerError::Failed("IncidentInternalNote table missing".to_string()))?;
    let public_tbl = find_table("IncidentPublicNote")
        .ok_or_else(|| HandlerError::Failed("IncidentPublicNote table missing".to_string()))?;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT s."_id", s."projectId", s."incidentId", s."slaStartedAt",
                      s."lastInternalNoteReminderSentAt", s."lastPublicNoteReminderSentAt",
                      s."status" AS "slaStatus", s."responseDeadline", s."resolutionDeadline",
                      s."respondedAt", i."currentIncidentStateId", i."title" AS "incidentTitle",
                      i."incidentNumber", i."incidentNumberWithPrefix",
                      COALESCE(i."isPrivate", FALSE) AS "isPrivate",
                      r."internalNoteReminderIntervalInMinutes",
                      r."publicNoteReminderIntervalInMinutes",
                      r."internalNoteReminderTemplate",
                      r."publicNoteReminderTemplate"
               FROM "IncidentSla" s
               JOIN "Incident" i ON i."_id" = s."incidentId" AND i."deletedAt" IS NULL
               JOIN "IncidentSlaRule" r ON r."_id" = s."incidentSlaRuleId" AND r."deletedAt" IS NULL
               WHERE s."deletedAt" IS NULL
                 AND s."status" <> 'Met'
                 AND s."resolvedAt" IS NULL
                 AND (
                     COALESCE(r."internalNoteReminderIntervalInMinutes", 0) > 0
                     OR COALESCE(r."publicNoteReminderIntervalInMinutes", 0) > 0
                 )
                 AND ($1::uuid IS NULL OR s."_id" > $1)
               ORDER BY s."_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let sla_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(sla_id);
            if deadline.has_passed() {
                break;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
            let cur_state_id: Option<Uuid> = row.try_get("currentIncidentStateId").ok().flatten();
            let incident_title: String = row.try_get("incidentTitle").unwrap_or_default();
            let is_private: bool = row.try_get("isPrivate").unwrap_or(false);
            let sla_started_at: DateTime<Utc> = row.try_get("slaStartedAt").unwrap_or(now);
            let last_internal: Option<DateTime<Utc>> =
                row.try_get("lastInternalNoteReminderSentAt").ok().flatten();
            let last_public: Option<DateTime<Utc>> =
                row.try_get("lastPublicNoteReminderSentAt").ok().flatten();
            let internal_mins: Option<i32> = row
                .try_get("internalNoteReminderIntervalInMinutes")
                .ok()
                .flatten();
            let public_mins: Option<i32> = row
                .try_get("publicNoteReminderIntervalInMinutes")
                .ok()
                .flatten();
            let internal_tpl: Option<String> =
                row.try_get("internalNoteReminderTemplate").ok().flatten();
            let public_tpl: Option<String> =
                row.try_get("publicNoteReminderTemplate").ok().flatten();
            let incident_number: Option<i32> = row.try_get("incidentNumber").ok().flatten();
            let number_with_prefix: Option<String> =
                row.try_get("incidentNumberWithPrefix").ok().flatten();
            // What the notes' placeholders read (Node's `processTemplate`).
            let facts = sla_note_reminder::NoteFacts {
                incident_title: incident_title.clone(),
                incident_number: sla_note_reminder::incident_number_text(
                    incident_number,
                    number_with_prefix.as_deref(),
                ),
                sla_status: row
                    .try_get::<Option<String>, _>("slaStatus")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                sla_started_at: row.try_get("slaStartedAt").ok().flatten(),
                response_deadline: row.try_get("responseDeadline").ok().flatten(),
                resolution_deadline: row.try_get("resolutionDeadline").ok().flatten(),
                responded_at: row.try_get("respondedAt").ok().flatten(),
            };

            let res: Result<u64, String> = async {
                let states = load_state_definitions(&deps.pool, "IncidentState", project_id)
                    .await
                    .map_err(|e| e.to_string())?;
                if cur_state_id.is_some_and(|sid| is_resolved_among(&states, &sid.to_string())) {
                    return Ok(0);
                }

                let mut posted = 0u64;
                if let Some(mins) = internal_mins.filter(|&m| m > 0) {
                    let anchor = last_internal.unwrap_or(sla_started_at);
                    if now >= anchor + ChronoDuration::minutes(i64::from(mins)) {
                        let note_body = sla_note_reminder::fill_template(
                            sla_note_reminder::template_or(
                                internal_tpl.as_deref(),
                                sla_note_reminder::DEFAULT_INTERNAL_NOTE_TEMPLATE,
                            ),
                            &facts,
                            now,
                        );
                        let mut note_row = Map::new();
                        note_row.insert("projectId".to_string(), json!(project_id.to_string()));
                        note_row.insert("incidentId".to_string(), json!(incident_id.to_string()));
                        note_row.insert("note".to_string(), json!(note_body));
                        // Posted by OneUptime itself: its owners are not told of it, as Node
                        // marks it.
                        note_row.insert("isOwnerNotified".to_string(), json!(true));
                        deps.service
                            .create(internal_tbl, note_row, &root(), Vec::new())
                            .await
                            .map_err(|e| e.to_string())?;

                        let reminded = [("lastInternalNoteReminderSentAt", json!(now))];
                        deps.service
                            .write_columns("IncidentSla", sla_id, reminded)
                            .await
                            .map_err(|e| e.to_string())?;
                        posted = posted.saturating_add(1);
                    }
                }

                if !is_private {
                    if let Some(mins) = public_mins.filter(|&m| m > 0) {
                        let anchor = last_public.unwrap_or(sla_started_at);
                        if now >= anchor + ChronoDuration::minutes(i64::from(mins)) {
                            // Node's public read selects the number without its prefix.
                            let public_facts = sla_note_reminder::NoteFacts {
                                incident_number: sla_note_reminder::incident_number_text(
                                    incident_number,
                                    None,
                                ),
                                ..facts.clone()
                            };
                            let note_body = sla_note_reminder::fill_template(
                                sla_note_reminder::template_or(
                                    public_tpl.as_deref(),
                                    sla_note_reminder::DEFAULT_PUBLIC_NOTE_TEMPLATE,
                                ),
                                &public_facts,
                                now,
                            );
                            let mut note_row = Map::new();
                            note_row.insert("projectId".to_string(), json!(project_id.to_string()));
                            note_row
                                .insert("incidentId".to_string(), json!(incident_id.to_string()));
                            note_row.insert("note".to_string(), json!(note_body));
                            note_row.insert("isOwnerNotified".to_string(), json!(true));
                            // No time of its own: posted now, or when an approver approves it;
                            // and its subscribers are told as its incident says
                            // (`IncidentPublicNoteService.onBeforeCreate`).
                            deps.service
                                .create(public_tbl, note_row, &root(), Vec::new())
                                .await
                                .map_err(|e| e.to_string())?;

                            let reminded = [("lastPublicNoteReminderSentAt", json!(now))];
                            deps.service
                                .write_columns("IncidentSla", sla_id, reminded)
                                .await
                                .map_err(|e| e.to_string())?;
                            posted = posted.saturating_add(1);
                        }
                    }
                }

                Ok(posted)
            }
            .await;

            match res {
                Ok(n) => sent = sent.saturating_add(n),
                Err(err) => {
                    tracing::error!(
                        sla_id = %sla_id,
                        incident_id = %incident_id,
                        error = %err,
                        "SendNoteReminders failed for SLA; continuing"
                    );
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(sent)
}

// ============================================================================
// 6. Unresolved Reminder Notifications (`#14419` Finding 6)
// ============================================================================

// Keep unused InteractionProps import check clean (used via `root()`).
const _: fn() -> InteractionProps = root;
