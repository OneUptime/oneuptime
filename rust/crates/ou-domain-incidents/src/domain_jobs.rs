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

use crate::maintenance_schedule::MaintenanceTemplateSchedule;
use crate::owner_reminders::send_unresolved_reminders;
use crate::rules::{
    episode_grouping_lock_key, episode_record_lock_key, evaluate_alert_incident_rules,
    load_state_definitions, on_incident_state_changed_sla, AdvisoryLockGuard,
    AlertIncidentRuleResult, ReminderRecordKind,
};
use crate::sla::{IncidentSlaBreachType, IncidentSlaEngine, IncidentSlaRecord, IncidentSlaStatus};
use crate::sla_breach_notice;
use crate::sla_note_reminder;
use crate::state::{is_acknowledged_among, is_resolved_among, StateDefinition};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, InteractionProps};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::{failed, root, ExecutorDeps};
use ou_workers::user_notifications::UserNotificationService;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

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

/// Registers all domain worker job overrides onto `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(IncidentsDomainJobsExecutor { deps: deps.clone() });
    for job in OVERRIDDEN_JOBS {
        registry.register_job(job, Arc::clone(&executor));
    }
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
// 1. Episode Auto-Resolve & Auto-Acknowledge (`#14418` Finding 5)
// ============================================================================

/// Evaluates open alert or incident episodes using order-based state semantics:
/// - custom states placed after Resolved (e.g., "Closed") are treated as resolved;
/// - custom states placed after Acknowledged (e.g., "Investigating") are never moved back;
/// - transitions go through `deps.service.create` on `*EpisodeStateTimeline` so neighbor
///   `endsAt`, `resolvedAt`, feeds, on-call stop, and status page subscriber notifications run;
/// - per-episode failures are logged and isolated so remaining episodes still progress.
struct EpisodeAutoResolveTables {
    is_incident: bool,
    ep_table: &'static str,
    member_table: &'static str,
    rec_table: &'static str,
    state_table: &'static str,
    rule_table: &'static str,
    ep_col: &'static str,
    rec_col: &'static str,
    ep_state_col: &'static str,
    rec_state_col: &'static str,
    ep_rule_col: &'static str,
    all_resolved_col: &'static str,
    tl_table: &'static str,
    tl_state_col: &'static str,
}

impl EpisodeAutoResolveTables {
    fn for_kind(is_incident: bool) -> Self {
        if is_incident {
            Self {
                is_incident: true,
                ep_table: "IncidentEpisode",
                member_table: "IncidentEpisodeMember",
                rec_table: "Incident",
                state_table: "IncidentState",
                rule_table: "IncidentGroupingRule",
                ep_col: "incidentEpisodeId",
                rec_col: "incidentId",
                ep_state_col: "currentIncidentStateId",
                rec_state_col: "currentIncidentStateId",
                ep_rule_col: "incidentGroupingRuleId",
                all_resolved_col: "allIncidentsResolvedAt",
                tl_table: "IncidentEpisodeStateTimeline",
                tl_state_col: "incidentStateId",
            }
        } else {
            Self {
                is_incident: false,
                ep_table: "AlertEpisode",
                member_table: "AlertEpisodeMember",
                rec_table: "Alert",
                state_table: "AlertState",
                rule_table: "AlertGroupingRule",
                ep_col: "alertEpisodeId",
                rec_col: "alertId",
                ep_state_col: "currentAlertStateId",
                rec_state_col: "currentAlertStateId",
                ep_rule_col: "alertGroupingRuleId",
                all_resolved_col: "allAlertsResolvedAt",
                tl_table: "AlertEpisodeStateTimeline",
                tl_state_col: "alertStateId",
            }
        }
    }
}

struct AutoResolveEpisodeRow {
    ep_id: Uuid,
    project_id: Uuid,
    current_state_id: Option<Uuid>,
    all_resolved_at: Option<DateTime<Utc>>,
    grouping_rule_id: Option<Uuid>,
    grouping_key: Option<String>,
    enable_resolve_delay: bool,
    resolve_delay_mins: i32,
    is_flapping: bool,
    enable_flapping: bool,
    flapping_cooldown_mins: i32,
    is_visible_sp: bool,
    is_private: bool,
}

fn episode_resolution_lock_keys(
    ep_table: &str,
    project_id: Uuid,
    ep_id: Uuid,
    grouping_rule_id: Option<Uuid>,
    grouping_key: Option<&str>,
) -> Vec<i64> {
    let mut keys = Vec::with_capacity(2);
    if let (Some(rule_id), Some(gkey)) = (grouping_rule_id, grouping_key) {
        if !gkey.is_empty() {
            keys.push(episode_grouping_lock_key(project_id, rule_id, gkey));
        }
    }
    keys.push(episode_record_lock_key(ep_table, ep_id));
    keys
}

/// Re-checks under an already-held [`AdvisoryLockGuard`] that the episode is still unresolved
/// and every non-deleted member is in a resolved state.
async fn recheck_all_members_resolved_under_lock(
    deps: &ExecutorDeps,
    tables: &EpisodeAutoResolveTables,
    ep_id: Uuid,
    states: &[StateDefinition],
) -> Result<bool, String> {
    let ep_open: Option<(Option<Uuid>, Option<DateTime<Utc>>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{ep_state_col}", "resolvedAt"
               FROM "{ep_table}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            ep_state_col = tables.ep_state_col,
            ep_table = tables.ep_table,
        )))
        .bind(ep_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|e| e.to_string())?;
    let still_open = match ep_open {
        Some((st, res_at)) => {
            res_at.is_none() && st.is_none_or(|s| !is_resolved_among(states, &s.to_string()))
        }
        None => false,
    };
    if !still_open {
        return Ok(false);
    }

    let recheck: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT r."{rec_state_col}"
           FROM "{member_table}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#,
        rec_state_col = tables.rec_state_col,
        member_table = tables.member_table,
        rec_table = tables.rec_table,
        rec_col = tables.rec_col,
        ep_col = tables.ep_col,
    )))
    .bind(ep_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(!recheck.is_empty()
        && recheck
            .iter()
            .all(|sid| is_resolved_among(states, &sid.to_string())))
}

async fn auto_resolve_single_episode(
    deps: &ExecutorDeps,
    tables: &EpisodeAutoResolveTables,
    row: &AutoResolveEpisodeRow,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let states = load_state_definitions(&deps.pool, tables.state_table, row.project_id)
        .await
        .map_err(|e| e.to_string())?;
    let Some(cur_sid) = row.current_state_id else {
        return Ok(false);
    };
    if is_resolved_among(&states, &cur_sid.to_string()) {
        return Ok(false);
    }

    let member_states: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT r."{rec_state_col}"
           FROM "{member_table}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#,
        rec_state_col = tables.rec_state_col,
        member_table = tables.member_table,
        rec_table = tables.rec_table,
        rec_col = tables.rec_col,
        ep_col = tables.ep_col,
    )))
    .bind(row.ep_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|e| e.to_string())?;

    if member_states.is_empty() {
        if row.all_resolved_at.is_some() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{ep_table}"
                   SET "{all_resolved_col}" = NULL, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
                ep_table = tables.ep_table,
                all_resolved_col = tables.all_resolved_col,
            )))
            .bind(row.ep_id)
            .execute(&deps.pool)
            .await
            .map_err(|e| e.to_string())?;
        }
        return Ok(false);
    }

    let any_unresolved = member_states
        .iter()
        .any(|sid| !is_resolved_among(&states, &sid.to_string()));
    let any_unacknowledged = member_states.iter().any(|sid| {
        let s = sid.to_string();
        !is_acknowledged_among(&states, &s) && !is_resolved_among(&states, &s)
    });

    if any_unresolved {
        if row.all_resolved_at.is_some() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{ep_table}"
                   SET "{all_resolved_col}" = NULL, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
                ep_table = tables.ep_table,
                all_resolved_col = tables.all_resolved_col,
            )))
            .bind(row.ep_id)
            .execute(&deps.pool)
            .await
            .map_err(|e| e.to_string())?;
        }
        // Auto-acknowledge only when episode is not already at/past Acknowledged.
        if !any_unacknowledged && !is_acknowledged_among(&states, &cur_sid.to_string()) {
            if let Some(ack_state) = states.iter().find(|s| s.is_acknowledged_state) {
                let noun = if tables.is_incident {
                    "incidents"
                } else {
                    "alerts"
                };
                let cause = format!("All {noun} in this episode were acknowledged.");
                create_episode_timeline_via_service(
                    deps,
                    tables.is_incident,
                    tables.tl_table,
                    tables.ep_col,
                    tables.tl_state_col,
                    row.project_id,
                    row.ep_id,
                    &ack_state.id,
                    now,
                    &cause,
                    tables.is_incident && row.is_visible_sp && !row.is_private,
                )
                .await?;
                return Ok(true);
            }
        }
        return Ok(false);
    }

    // All members are resolved (including custom states placed after Resolved).
    let resolved_since = match row.all_resolved_at {
        Some(ts) => ts,
        None => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{ep_table}"
                   SET "{all_resolved_col}" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
                ep_table = tables.ep_table,
                all_resolved_col = tables.all_resolved_col,
            )))
            .bind(row.ep_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(|e| e.to_string())?;
            now
        }
    };

    let mut delay_mins = if row.enable_resolve_delay {
        i64::from(row.resolve_delay_mins.max(0))
    } else {
        0
    };
    if row.is_flapping && row.enable_flapping {
        delay_mins = delay_mins.max(i64::from(row.flapping_cooldown_mins.max(0)));
    }
    if now < resolved_since + ChronoDuration::minutes(delay_mins) {
        return Ok(false);
    }

    let Some(resolved_state) = states.iter().find(|s| s.is_resolved_state) else {
        return Ok(false);
    };

    // Hold unified grouping + episode advisory locks ACROSS both the member re-check and the
    // PgService timeline write so a member joining concurrently cannot be stranded in a
    // Resolved episode.
    let lock_keys = episode_resolution_lock_keys(
        tables.ep_table,
        row.project_id,
        row.ep_id,
        row.grouping_rule_id,
        row.grouping_key.as_deref(),
    );
    let lock_guard = AdvisoryLockGuard::acquire(&deps.pool, &lock_keys)
        .await
        .map_err(|e| e.to_string())?;

    if !recheck_all_members_resolved_under_lock(deps, tables, row.ep_id, &states).await? {
        lock_guard.release().await;
        return Ok(false);
    }

    let noun = if tables.is_incident {
        "incidents"
    } else {
        "alerts"
    };
    let cause = format!("All {noun} in this episode were resolved.");
    let write_res = create_episode_timeline_via_service(
        deps,
        tables.is_incident,
        tables.tl_table,
        tables.ep_col,
        tables.tl_state_col,
        row.project_id,
        row.ep_id,
        &resolved_state.id,
        now,
        &cause,
        tables.is_incident && row.is_visible_sp && !row.is_private,
    )
    .await;
    lock_guard.release().await;
    write_res?;
    Ok(true)
}

pub async fn auto_resolve_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    is_incident: bool,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let tables = EpisodeAutoResolveTables::for_kind(is_incident);
    let mut after_id: Option<Uuid> = None;
    let mut transitioned = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let extra_select = if is_incident {
            r#"FALSE AS "isFlapping",
               FALSE AS "enableFlappingDetection",
               0::int AS "flappingCooldownMinutes",
               COALESCE(ep."isVisibleOnStatusPage", FALSE) AS "isVisibleOnStatusPage",
               COALESCE(ep."isPrivate", FALSE) AS "isPrivate""#
        } else {
            r#"COALESCE(ep."isFlapping", FALSE) AS "isFlapping",
               COALESCE(rule."enableFlappingDetection", FALSE) AS "enableFlappingDetection",
               COALESCE(rule."flappingCooldownMinutes", 0)::int AS "flappingCooldownMinutes",
               FALSE AS "isVisibleOnStatusPage",
               COALESCE(ep."isPrivate", FALSE) AS "isPrivate""#
        };

        let sql = format!(
            r#"SELECT ep."_id", ep."projectId", ep."{ep_state_col}" AS "currentStateId",
                      ep."{all_resolved_col}" AS "allResolvedAt",
                      ep."{ep_rule_col}" AS "groupingRuleId",
                      ep."groupingKey" AS "groupingKey",
                      COALESCE(rule."enableResolveDelay", FALSE) AS "enableResolveDelay",
                      COALESCE(rule."resolveDelayMinutes", 0)::int AS "resolveDelayMinutes",
                      {extra_select}
               FROM "{ep_table}" AS ep
               LEFT JOIN "{rule_table}" AS rule
                 ON rule."_id" = ep."{ep_rule_col}" AND rule."deletedAt" IS NULL
               WHERE ep."deletedAt" IS NULL
                 AND ep."resolvedAt" IS NULL
                 AND ($1::uuid IS NULL OR ep."_id" > $1)
               ORDER BY ep."_id" ASC
               LIMIT $2"#,
            ep_state_col = tables.ep_state_col,
            all_resolved_col = tables.all_resolved_col,
            ep_table = tables.ep_table,
            rule_table = tables.rule_table,
            ep_rule_col = tables.ep_rule_col,
        );

        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(after_id)
            .bind(PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let ep_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(ep_id);
            if deadline.has_passed() {
                break;
            }
            let episode_row = AutoResolveEpisodeRow {
                ep_id,
                project_id: row.try_get("projectId").map_err(failed)?,
                current_state_id: row.try_get("currentStateId").ok().flatten(),
                all_resolved_at: row.try_get("allResolvedAt").ok().flatten(),
                grouping_rule_id: row.try_get("groupingRuleId").ok().flatten(),
                grouping_key: row.try_get("groupingKey").ok().flatten(),
                enable_resolve_delay: row.try_get("enableResolveDelay").unwrap_or(false),
                resolve_delay_mins: row.try_get("resolveDelayMinutes").unwrap_or(0),
                is_flapping: row.try_get("isFlapping").unwrap_or(false),
                enable_flapping: row.try_get("enableFlappingDetection").unwrap_or(false),
                flapping_cooldown_mins: row.try_get("flappingCooldownMinutes").unwrap_or(0),
                is_visible_sp: row.try_get("isVisibleOnStatusPage").unwrap_or(false),
                is_private: row.try_get("isPrivate").unwrap_or(false),
            };

            match auto_resolve_single_episode(deps, &tables, &episode_row, now).await {
                Ok(true) => transitioned = transitioned.saturating_add(1),
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        episode_id = %episode_row.ep_id,
                        project_id = %episode_row.project_id,
                        table = tables.ep_table,
                        error = %err,
                        "AutoResolve failed for episode; continuing with remaining episodes"
                    );
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(transitioned)
}

// ============================================================================
// 2. Episode Resolve Inactive (`#14418` Finding 5)
// ============================================================================

/// Resolves open episodes whose `last*AddedAt` exceeds their grouping rule's
/// `inactivityTimeoutMinutes`:
/// - judges open state by state `order` (never re-resolving "Closed");
/// - acquires a PG advisory lock and re-checks `last*AddedAt` before resolving so an episode
///   receiving a fresh member is never wrongly resolved;
/// - transitions through `deps.service.create` on `*EpisodeStateTimeline`, letting hooks cascade
///   to open member incidents/alerts (releasing monitors, closing SLAs, telling subscribers).
pub async fn resolve_inactive_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    is_incident: bool,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let (
        ep_table,
        state_table,
        rule_table,
        ep_col,
        ep_state_col,
        ep_rule_col,
        last_added_col,
        tl_table,
        tl_state_col,
    ) = if is_incident {
        (
            "IncidentEpisode",
            "IncidentState",
            "IncidentGroupingRule",
            "incidentEpisodeId",
            "currentIncidentStateId",
            "incidentGroupingRuleId",
            "lastIncidentAddedAt",
            "IncidentEpisodeStateTimeline",
            "incidentStateId",
        )
    } else {
        (
            "AlertEpisode",
            "AlertState",
            "AlertGroupingRule",
            "alertEpisodeId",
            "currentAlertStateId",
            "alertGroupingRuleId",
            "lastAlertAddedAt",
            "AlertEpisodeStateTimeline",
            "alertStateId",
        )
    };

    let mut after_id: Option<Uuid> = None;
    let mut resolved = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let sp_col = if is_incident {
            r#"COALESCE(ep."isVisibleOnStatusPage", FALSE) AS "isVisibleOnStatusPage""#
        } else {
            r#"FALSE AS "isVisibleOnStatusPage""#
        };
        let sql = format!(
            r#"SELECT ep."_id", ep."projectId", ep."{ep_state_col}" AS "currentStateId",
                      ep."{ep_rule_col}" AS "groupingRuleId",
                      ep."groupingKey" AS "groupingKey",
                      rule."inactivityTimeoutMinutes"::int AS "timeoutMins",
                      {sp_col},
                      COALESCE(ep."isPrivate", FALSE) AS "isPrivate"
               FROM "{ep_table}" AS ep
               INNER JOIN "{rule_table}" AS rule
                 ON rule."_id" = ep."{ep_rule_col}" AND rule."deletedAt" IS NULL
               WHERE ep."deletedAt" IS NULL
                 AND ep."resolvedAt" IS NULL
                 AND COALESCE(rule."enableInactivityTimeout", FALSE) = TRUE
                 AND rule."inactivityTimeoutMinutes" IS NOT NULL
                 AND rule."inactivityTimeoutMinutes" > 0
                 AND COALESCE(ep."{last_added_col}", ep."createdAt")
                     + make_interval(mins => rule."inactivityTimeoutMinutes"::int) <= $1
                 AND ($2::uuid IS NULL OR ep."_id" > $2)
               ORDER BY ep."_id" ASC
               LIMIT $3"#
        );

        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(now)
            .bind(after_id)
            .bind(PAGE_SIZE)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let ep_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(ep_id);
            if deadline.has_passed() {
                break;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let current_state_id: Option<Uuid> = row.try_get("currentStateId").ok().flatten();
            let grouping_rule_id: Option<Uuid> = row.try_get("groupingRuleId").ok().flatten();
            let grouping_key: Option<String> = row.try_get("groupingKey").ok().flatten();
            let timeout_mins: i32 = row.try_get("timeoutMins").unwrap_or(0);
            let is_visible_sp: bool = row.try_get("isVisibleOnStatusPage").unwrap_or(false);
            let is_private: bool = row.try_get("isPrivate").unwrap_or(false);

            let res: Result<bool, String> = async {
                let states = load_state_definitions(&deps.pool, state_table, project_id)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(cur_sid) = current_state_id {
                    if is_resolved_among(&states, &cur_sid.to_string()) {
                        return Ok(false);
                    }
                }
                let Some(resolved_state) = states.iter().find(|s| s.is_resolved_state) else {
                    return Ok(false);
                };

                // Hold unified grouping + episode advisory locks ACROSS both the activity re-check
                // and the PgService timeline write so concurrent joins win cleanly.
                let lock_keys = episode_resolution_lock_keys(
                    ep_table,
                    project_id,
                    ep_id,
                    grouping_rule_id,
                    grouping_key.as_deref(),
                );
                let lock_guard = AdvisoryLockGuard::acquire(&deps.pool, &lock_keys)
                    .await
                    .map_err(|e| e.to_string())?;

                type FreshInactiveRow = (Option<Uuid>, Option<DateTime<Utc>>, DateTime<Utc>);
                let fresh: Option<FreshInactiveRow> =
                    sqlx::query_as(sqlx::AssertSqlSafe(format!(
                        r#"SELECT "{ep_state_col}", "resolvedAt", COALESCE("{last_added_col}", "createdAt")
                           FROM "{ep_table}"
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                    )))
                    .bind(ep_id)
                    .fetch_optional(&deps.pool)
                    .await
                    .map_err(|e| e.to_string())?;
                let still_inactive = match fresh {
                    Some((st, res_at, last_act)) => {
                        res_at.is_none()
                            && st.is_none_or(|s| !is_resolved_among(&states, &s.to_string()))
                            && last_act + ChronoDuration::minutes(i64::from(timeout_mins)) <= now
                    }
                    None => false,
                };
                if !still_inactive {
                    lock_guard.release().await;
                    return Ok(false);
                }

                let cause = format!(
                    "Episode auto-resolved after {timeout_mins} minutes of inactivity."
                );
                let write_res = create_episode_timeline_via_service(
                    deps,
                    is_incident,
                    tl_table,
                    ep_col,
                    tl_state_col,
                    project_id,
                    ep_id,
                    &resolved_state.id,
                    now,
                    &cause,
                    is_incident && is_visible_sp && !is_private,
                )
                .await;
                lock_guard.release().await;
                write_res?;
                Ok(true)
            }
            .await;

            match res {
                Ok(true) => resolved = resolved.saturating_add(1),
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        episode_id = %ep_id,
                        project_id = %project_id,
                        table = ep_table,
                        error = %err,
                        "ResolveInactiveEpisodes failed for episode; continuing"
                    );
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(resolved)
}

#[allow(clippy::too_many_arguments)]
async fn create_episode_timeline_via_service(
    deps: &ExecutorDeps,
    is_incident: bool,
    tl_table_name: &str,
    ep_col: &str,
    tl_state_col: &str,
    project_id: Uuid,
    episode_id: Uuid,
    target_state_id: &str,
    starts_at: DateTime<Utc>,
    root_cause: &str,
    notify_subscribers: bool,
) -> Result<(), String> {
    let tl_table = find_table(tl_table_name)
        .ok_or_else(|| format!("Table metadata missing for {tl_table_name}"))?;
    let mut row = Map::new();
    row.insert("projectId".to_string(), json!(project_id.to_string()));
    row.insert(ep_col.to_string(), json!(episode_id.to_string()));
    row.insert(tl_state_col.to_string(), json!(target_state_id));
    row.insert("startsAt".to_string(), json!(starts_at.to_rfc3339()));
    row.insert("rootCause".to_string(), json!(root_cause));
    row.insert("isOwnerNotified".to_string(), json!(false));
    if is_incident {
        row.insert(
            "shouldStatusPageSubscribersBeNotified".to_string(),
            json!(notify_subscribers),
        );
        row.insert(
            "subscriberNotificationStatus".to_string(),
            json!(if notify_subscribers {
                "Pending"
            } else {
                "Skipped"
            }),
        );
    }
    deps.service
        .create(tl_table, row, &root(), Vec::new())
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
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

/// Scans open `IncidentSla` rows for at-risk / response breach / resolution breach,
/// auto-closing any SLA whose incident is already in a resolved-or-later state (by order),
/// and notifying incident owners on breach with per-SLA error isolation.
pub async fn check_sla_breaches(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let notif_service = UserNotificationService::from_executor_deps(deps);
    let mut after_id: Option<Uuid> = None;
    let mut updated = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT s."_id", s."projectId", s."incidentId", s."incidentSlaRuleId",
                      s."slaStartedAt", s."responseDeadline", s."resolutionDeadline",
                      s."respondedAt", s."resolvedAt", s."status", s."breachNotificationSentAt",
                      i."currentIncidentStateId", i."title" AS "incidentTitle",
                      i."incidentNumberWithPrefix",
                      r."name" AS "ruleName",
                      r."responseTimeInMinutes", r."resolutionTimeInMinutes",
                      r."atRiskThresholdInPercentage"
               FROM "IncidentSla" s
               JOIN "Incident" i ON i."_id" = s."incidentId" AND i."deletedAt" IS NULL
               LEFT JOIN "IncidentSlaRule" r ON r."_id" = s."incidentSlaRuleId" AND r."deletedAt" IS NULL
               WHERE s."deletedAt" IS NULL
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
            let rule_name: Option<String> = row.try_get("ruleName").ok().flatten();
            let at_risk_pct: Option<i32> =
                row.try_get("atRiskThresholdInPercentage").ok().flatten();

            let res: Result<bool, String> = async {
                let states = load_state_definitions(&deps.pool, "IncidentState", project_id)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(sid) = cur_state_id {
                    if is_resolved_among(&states, &sid.to_string()) {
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

                let next_status = sla_status_str(check.new_status);
                if check.breach_type.is_some() {
                    sqlx::query(
                        r#"UPDATE "IncidentSla"
                           SET "status" = $2,
                               "breachNotificationSentAt" = COALESCE("breachNotificationSentAt", $3),
                               "updatedAt" = NOW(),
                               "version" = "version" + 1
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(sla_id)
                    .bind(next_status)
                    .bind(now)
                    .execute(&deps.pool)
                    .await
                    .map_err(|e| e.to_string())?;

                    // Each breach is told of, as Node's job told of it: the response
                    // deadline's, then the resolution deadline's (`sendBreachNotification`).
                    let breach = match check.breach_type {
                        Some(IncidentSlaBreachType::Response) => Some((
                            sla_breach_notice::SlaBreachType::Response,
                            response_deadline,
                        )),
                        Some(IncidentSlaBreachType::Resolution) => Some((
                            sla_breach_notice::SlaBreachType::Resolution,
                            resolution_deadline,
                        )),
                        None => None,
                    };
                    if let Some((breach_type, missed_deadline)) = breach {
                        sla_breach_notice::tell_owners_of_breach(
                            &deps.pool,
                            &notif_service,
                            &deps.public_base_url(),
                            project_id,
                            incident_id,
                            breach_type,
                            missed_deadline,
                            rule_name.clone(),
                            now,
                        )
                        .await;
                    }
                } else {
                    sqlx::query(
                        r#"UPDATE "IncidentSla"
                           SET "status" = $2,
                               "updatedAt" = NOW(),
                               "version" = "version" + 1
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(sla_id)
                    .bind(next_status)
                    .execute(&deps.pool)
                    .await
                    .map_err(|e| e.to_string())?;
                }
                Ok(true)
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
                      i."currentIncidentStateId", i."title" AS "incidentTitle",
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

                        sqlx::query(
                            r#"UPDATE "IncidentSla"
                               SET "lastInternalNoteReminderSentAt" = $2, "updatedAt" = NOW()
                               WHERE "_id" = $1"#,
                        )
                        .bind(sla_id)
                        .bind(now)
                        .execute(&deps.pool)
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

                            sqlx::query(
                                r#"UPDATE "IncidentSla"
                                   SET "lastPublicNoteReminderSentAt" = $2, "updatedAt" = NOW()
                                   WHERE "_id" = $1"#,
                            )
                            .bind(sla_id)
                            .bind(now)
                            .execute(&deps.pool)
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
// 5. ScheduledMaintenance:ScheduleRecurringEvents (`#14420` Finding 1)
// ============================================================================

/// Relation mapping from `ScheduledMaintenanceTemplate*` join table to `ScheduledMaintenance`
/// `PgService` M2M field name, filtered to live rows belonging to the template's `projectId`.
const TEMPLATE_RELATIONS: [(&str, &str, &str, &str); 19] = [
    (
        "ScheduledMaintenanceTemplateMonitor",
        "monitorId",
        "Monitor",
        "monitors",
    ),
    (
        "ScheduledMaintenanceTemplateStatusPage",
        "statusPageId",
        "StatusPage",
        "statusPages",
    ),
    (
        "ScheduledMaintenanceTemplateLabel",
        "labelId",
        "Label",
        "labels",
    ),
    (
        "ScheduledMaintenanceTemplateHost",
        "hostId",
        "Host",
        "hosts",
    ),
    (
        "ScheduledMaintenanceTemplateKubernetesCluster",
        "kubernetesClusterId",
        "KubernetesCluster",
        "kubernetesClusters",
    ),
    (
        "ScheduledMaintenanceTemplateDockerHost",
        "dockerHostId",
        "DockerHost",
        "dockerHosts",
    ),
    (
        "ScheduledMaintenanceTemplatePodmanHost",
        "podmanHostId",
        "PodmanHost",
        "podmanHosts",
    ),
    (
        "ScheduledMaintenanceTemplateService",
        "serviceId",
        "Service",
        "services",
    ),
    (
        "ScheduledMaintenanceTemplateCephCluster",
        "cephClusterId",
        "CephCluster",
        "cephClusters",
    ),
    (
        "ScheduledMaintenanceTemplateCloudResource",
        "cloudResourceId",
        "CloudResource",
        "cloudResources",
    ),
    (
        "ScheduledMaintenanceTemplateDatabaseServer",
        "databaseServerId",
        "DatabaseServer",
        "databaseServers",
    ),
    (
        "ScheduledMaintenanceTemplateDockerSwarmCluster",
        "dockerSwarmClusterId",
        "DockerSwarmCluster",
        "dockerSwarmClusters",
    ),
    (
        "ScheduledMaintenanceTemplateIoTFleet",
        "iotFleetId",
        "IoTFleet",
        "iotFleets",
    ),
    (
        "ScheduledMaintenanceTemplateNetworkSite",
        "networkSiteId",
        "NetworkSite",
        "networkSites",
    ),
    (
        "ScheduledMaintenanceTemplateOpenStackCloud",
        "openStackCloudId",
        "OpenStackCloud",
        "openStackClouds",
    ),
    (
        "ScheduledMaintenanceTemplateProxmoxCluster",
        "proxmoxClusterId",
        "ProxmoxCluster",
        "proxmoxClusters",
    ),
    (
        "ScheduledMaintenanceTemplateStorageArray",
        "storageArrayId",
        "StorageArray",
        "storageArrays",
    ),
    (
        "ScheduledMaintenanceTemplateVMwareVCenter",
        "vmwareVCenterId",
        "VMwareVCenter",
        "vmwareVCenters",
    ),
    (
        "ScheduledMaintenanceTemplateXcpNgPool",
        "xcpNgPoolId",
        "XcpNgPool",
        "xcpNgPools",
    ),
];

/// Creates due recurring `ScheduledMaintenance` events from `ScheduledMaintenanceTemplate`
/// using DST-safe calendar recurrence, copying all template relations & owners and creating the
/// event through `deps.service.create_with` so hooks, rules, timelines, and reminders run.
pub async fn schedule_recurring_maintenance_events(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let maint_table = find_table("ScheduledMaintenance")
        .ok_or_else(|| HandlerError::Failed("ScheduledMaintenance table missing".to_string()))?;

    let mut after_id: Option<Uuid> = None;
    let mut created_count = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "title", "description", "changeMonitorStatusToId",
                      "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
                      "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
                      "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
                      "customFields", "recurringInterval",
                      "firstEventScheduledAt", "firstEventStartsAt", "firstEventEndsAt",
                      "scheduleNextEventAt", "sendSubscriberNotificationsOnBeforeTheEvent",
                      "timezone"
               FROM "ScheduledMaintenanceTemplate"
               WHERE "deletedAt" IS NULL
                 AND COALESCE("isRecurringEvent", FALSE) = TRUE
                 AND "scheduleNextEventAt" IS NOT NULL
                 AND "scheduleNextEventAt" <= $1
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

        for row in &rows {
            let tpl_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(tpl_id);
            if deadline.has_passed() {
                break;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;

            let res: Result<bool, String> = async {
                let first_scheduled: Option<DateTime<Utc>> =
                    row.try_get("firstEventScheduledAt").ok().flatten();
                let first_starts: Option<DateTime<Utc>> =
                    row.try_get("firstEventStartsAt").ok().flatten();
                let first_ends: Option<DateTime<Utc>> =
                    row.try_get("firstEventEndsAt").ok().flatten();
                let due_at: Option<DateTime<Utc>> =
                    row.try_get("scheduleNextEventAt").ok().flatten();
                let recurring_val: Option<Value> = row.try_get("recurringInterval").ok().flatten();
                let timezone: Option<String> = row.try_get("timezone").ok().flatten();

                let (Some(first_scheduled), Some(first_starts), Some(first_ends), Some(due_at)) =
                    (first_scheduled, first_starts, first_ends, due_at)
                else {
                    return Ok(false);
                };

                let Some(schedule) = MaintenanceTemplateSchedule::from_fields(
                    first_scheduled,
                    first_starts,
                    first_ends,
                    recurring_val.as_ref(),
                    timezone.as_deref(),
                ) else {
                    return Ok(false);
                };

                let due = schedule.due_event(due_at, now);

                // Persist next schedule time BEFORE creating the event so a transient failure
                // or slow hook cannot cause duplicate events on overlapping ticks.
                sqlx::query(
                    r#"UPDATE "ScheduledMaintenanceTemplate"
                       SET "scheduleNextEventAt" = $2,
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(tpl_id)
                .bind(due.next_event_at)
                .execute(&deps.pool)
                .await
                .map_err(|e| e.to_string())?;

                let Some(event_times) = due.event else {
                    return Ok(false);
                };

                let title: String = row
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Scheduled Maintenance".to_string());
                let description: Option<String> = row.try_get("description").ok().flatten();
                let change_mon_status: Option<Uuid> =
                    row.try_get("changeMonitorStatusToId").ok().flatten();
                let notify_created: bool = row
                    .try_get("shouldStatusPageSubscribersBeNotifiedOnEventCreated")
                    .unwrap_or(true);
                let notify_ongoing: bool = row
                    .try_get("shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing")
                    .unwrap_or(true);
                let notify_ended: bool = row
                    .try_get("shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded")
                    .unwrap_or(true);
                let custom_fields: Option<Value> = row.try_get("customFields").ok().flatten();
                let before_event_notifs: Option<Value> = row
                    .try_get("sendSubscriberNotificationsOnBeforeTheEvent")
                    .ok()
                    .flatten();

                let mut data = Map::new();
                data.insert("projectId".to_string(), json!(project_id.to_string()));
                data.insert("title".to_string(), json!(title));
                if let Some(desc) = description {
                    data.insert("description".to_string(), json!(desc));
                }
                data.insert(
                    "startsAt".to_string(),
                    json!(event_times.starts_at.to_rfc3339()),
                );
                data.insert(
                    "endsAt".to_string(),
                    json!(event_times.ends_at.to_rfc3339()),
                );
                if let Some(status_id) = change_mon_status {
                    // Verify status still exists in project before referencing it.
                    let exists: bool = sqlx::query_scalar(
                        r#"SELECT EXISTS(
                               SELECT 1 FROM "MonitorStatus"
                               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                           )"#,
                    )
                    .bind(status_id)
                    .bind(project_id)
                    .fetch_one(&deps.pool)
                    .await
                    .map_err(|e| e.to_string())?;
                    if exists {
                        data.insert(
                            "changeMonitorStatusToId".to_string(),
                            json!(status_id.to_string()),
                        );
                    }
                }
                data.insert(
                    "shouldStatusPageSubscribersBeNotifiedOnEventCreated".to_string(),
                    json!(notify_created),
                );
                data.insert(
                    "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing".to_string(),
                    json!(notify_ongoing),
                );
                data.insert(
                    "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded".to_string(),
                    json!(notify_ended),
                );
                if let Some(cf) = custom_fields {
                    data.insert("customFields".to_string(), cf);
                }
                if let Some(before_notifs) = before_event_notifs {
                    data.insert(
                        "sendSubscriberNotificationsOnBeforeTheEvent".to_string(),
                        before_notifs,
                    );
                }

                // Copy all live project-scoped M2M relations from the template.
                for (join_tbl, target_col, target_tbl, field_name) in TEMPLATE_RELATIONS {
                    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                        r#"SELECT j."{target_col}"
                           FROM "{join_tbl}" j
                           JOIN "{target_tbl}" t
                             ON t."_id" = j."{target_col}"
                            AND t."projectId" = $2
                            AND t."deletedAt" IS NULL
                           WHERE j."scheduledMaintenanceTemplateId" = $1"#
                    )))
                    .bind(tpl_id)
                    .bind(project_id)
                    .fetch_all(&deps.pool)
                    .await
                    .map_err(|e| e.to_string())?;
                    if !ids.is_empty() {
                        let stubs: Vec<Value> = ids
                            .into_iter()
                            .map(|id| json!({ "_id": id.to_string() }))
                            .collect();
                        data.insert(field_name.to_string(), Value::Array(stubs));
                    }
                }

                // Copy template owners via `miscDataProps` (`ownerUsers` / `ownerTeams`).
                let owner_users: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "userId"
                       FROM "ScheduledMaintenanceTemplateOwnerUser"
                       WHERE "scheduledMaintenanceTemplateId" = $1
                         AND "projectId" = $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(tpl_id)
                .bind(project_id)
                .fetch_all(&deps.pool)
                .await
                .map_err(|e| e.to_string())?;
                let owner_teams: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "teamId"
                       FROM "ScheduledMaintenanceTemplateOwnerTeam"
                       WHERE "scheduledMaintenanceTemplateId" = $1
                         AND "projectId" = $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(tpl_id)
                .bind(project_id)
                .fetch_all(&deps.pool)
                .await
                .map_err(|e| e.to_string())?;

                let mut create_by = CreateBy::new(data, root());
                if !owner_users.is_empty() {
                    create_by.misc_data_props.insert(
                        "ownerUsers".to_string(),
                        Value::Array(
                            owner_users
                                .into_iter()
                                .map(|u| json!(u.to_string()))
                                .collect(),
                        ),
                    );
                }
                if !owner_teams.is_empty() {
                    create_by.misc_data_props.insert(
                        "ownerTeams".to_string(),
                        Value::Array(
                            owner_teams
                                .into_iter()
                                .map(|t| json!(t.to_string()))
                                .collect(),
                        ),
                    );
                }

                deps.service
                    .create_with(maint_table, create_by)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }
            .await;

            match res {
                Ok(true) => created_count = created_count.saturating_add(1),
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        template_id = %tpl_id,
                        project_id = %project_id,
                        error = %err,
                        "ScheduleRecurringEvents failed for template; continuing"
                    );
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(created_count)
}

// ============================================================================
// 6. Unresolved Reminder Notifications (`#14419` Finding 6)
// ============================================================================

// Keep unused InteractionProps import check clean (used via `root()`).
const _: fn() -> InteractionProps = root;
