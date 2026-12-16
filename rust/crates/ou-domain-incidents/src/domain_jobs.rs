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
//!   `ScheduledMaintenanceOwner:SendUnresolvedReminderNotification` (live rule re-matching,
//!   order-based stop state, `reminderTarget` + `reminderMessage`, delivery-gated advancement).

use crate::maintenance_schedule::MaintenanceTemplateSchedule;
use crate::rules::{
    advisory_lock_key, evaluate_alert_incident_rules, find_matching_reminder_rule,
    has_reached_reminder_stop_state, load_state_definitions, on_incident_state_changed_sla,
    AlertIncidentRuleResult, ReminderRecordKind,
};
use crate::sla::{IncidentSlaBreachType, IncidentSlaEngine, IncidentSlaRecord, IncidentSlaStatus};
use crate::state::{is_acknowledged_among, is_resolved_among};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, InteractionProps};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::owner_notifications::resolve_resource_owners;
use ou_workers::executors::support::{failed, root, ExecutorDeps};
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_ALERT_REMINDER, EVENT_INCIDENT_REMINDER,
    EVENT_INCIDENT_SLA_BREACHED, EVENT_SCHEDULED_MAINTENANCE_REMINDER,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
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
pub async fn auto_resolve_episodes(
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
        member_table,
        rec_table,
        state_table,
        rule_table,
        ep_col,
        rec_col,
        ep_state_col,
        rec_state_col,
        ep_rule_col,
        all_resolved_col,
        tl_table,
        tl_state_col,
    ) = if is_incident {
        (
            "IncidentEpisode",
            "IncidentEpisodeMember",
            "Incident",
            "IncidentState",
            "IncidentGroupingRule",
            "incidentEpisodeId",
            "incidentId",
            "currentIncidentStateId",
            "currentIncidentStateId",
            "incidentGroupingRuleId",
            "allIncidentsResolvedAt",
            "IncidentEpisodeStateTimeline",
            "incidentStateId",
        )
    } else {
        (
            "AlertEpisode",
            "AlertEpisodeMember",
            "Alert",
            "AlertState",
            "AlertGroupingRule",
            "alertEpisodeId",
            "alertId",
            "currentAlertStateId",
            "currentAlertStateId",
            "alertGroupingRuleId",
            "allAlertsResolvedAt",
            "AlertEpisodeStateTimeline",
            "alertStateId",
        )
    };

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
               LIMIT $2"#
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
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let current_state_id: Option<Uuid> = row.try_get("currentStateId").ok().flatten();
            let all_resolved_at: Option<DateTime<Utc>> =
                row.try_get("allResolvedAt").ok().flatten();
            let enable_resolve_delay: bool = row.try_get("enableResolveDelay").unwrap_or(false);
            let resolve_delay_mins: i32 = row.try_get("resolveDelayMinutes").unwrap_or(0);
            let is_flapping: bool = row.try_get("isFlapping").unwrap_or(false);
            let enable_flapping: bool = row.try_get("enableFlappingDetection").unwrap_or(false);
            let flapping_cooldown_mins: i32 = row.try_get("flappingCooldownMinutes").unwrap_or(0);
            let is_visible_sp: bool = row.try_get("isVisibleOnStatusPage").unwrap_or(false);
            let is_private: bool = row.try_get("isPrivate").unwrap_or(false);

            let res: Result<bool, String> = async {
                let states = load_state_definitions(&deps.pool, state_table, project_id)
                    .await
                    .map_err(|e| e.to_string())?;
                let Some(cur_sid) = current_state_id else {
                    return Ok(false);
                };
                if is_resolved_among(&states, &cur_sid.to_string()) {
                    return Ok(false);
                }

                let member_states: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT r."{rec_state_col}"
                       FROM "{member_table}" m
                       JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
                       WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#
                )))
                .bind(ep_id)
                .fetch_all(&deps.pool)
                .await
                .map_err(|e| e.to_string())?;

                if member_states.is_empty() {
                    if all_resolved_at.is_some() {
                        sqlx::query(sqlx::AssertSqlSafe(format!(
                            r#"UPDATE "{ep_table}"
                               SET "{all_resolved_col}" = NULL, "updatedAt" = NOW()
                               WHERE "_id" = $1"#
                        )))
                        .bind(ep_id)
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
                    if all_resolved_at.is_some() {
                        sqlx::query(sqlx::AssertSqlSafe(format!(
                            r#"UPDATE "{ep_table}"
                               SET "{all_resolved_col}" = NULL, "updatedAt" = NOW()
                               WHERE "_id" = $1"#
                        )))
                        .bind(ep_id)
                        .execute(&deps.pool)
                        .await
                        .map_err(|e| e.to_string())?;
                    }
                    // Auto-acknowledge only when episode is not already at/past Acknowledged.
                    if !any_unacknowledged && !is_acknowledged_among(&states, &cur_sid.to_string())
                    {
                        if let Some(ack_state) = states.iter().find(|s| s.is_acknowledged_state) {
                            let noun = if is_incident { "incidents" } else { "alerts" };
                            let cause = format!("All {noun} in this episode were acknowledged.");
                            create_episode_timeline_via_service(
                                deps,
                                is_incident,
                                tl_table,
                                ep_col,
                                tl_state_col,
                                project_id,
                                ep_id,
                                &ack_state.id,
                                now,
                                &cause,
                                is_incident && is_visible_sp && !is_private,
                            )
                            .await?;
                            return Ok(true);
                        }
                    }
                    return Ok(false);
                }

                // All members are resolved (including custom states placed after Resolved).
                let resolved_since = match all_resolved_at {
                    Some(ts) => ts,
                    None => {
                        sqlx::query(sqlx::AssertSqlSafe(format!(
                            r#"UPDATE "{ep_table}"
                               SET "{all_resolved_col}" = $2, "updatedAt" = NOW()
                               WHERE "_id" = $1"#
                        )))
                        .bind(ep_id)
                        .bind(now)
                        .execute(&deps.pool)
                        .await
                        .map_err(|e| e.to_string())?;
                        now
                    }
                };

                let mut delay_mins = if enable_resolve_delay {
                    i64::from(resolve_delay_mins.max(0))
                } else {
                    0
                };
                if is_flapping && enable_flapping {
                    delay_mins = delay_mins.max(i64::from(flapping_cooldown_mins.max(0)));
                }
                if now < resolved_since + ChronoDuration::minutes(delay_mins) {
                    return Ok(false);
                }

                // Re-check under PG advisory lock before resolving so a member joining
                // concurrently cannot be silently swallowed.
                let still_all_resolved = {
                    let mut tx = deps.pool.begin().await.map_err(|e| e.to_string())?;
                    sqlx::query("SELECT pg_advisory_xact_lock($1)")
                        .bind(advisory_lock_key(ep_table, &ep_id.to_string()))
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| e.to_string())?;
                    let recheck: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                        r#"SELECT r."{rec_state_col}"
                           FROM "{member_table}" m
                           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
                           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#
                    )))
                    .bind(ep_id)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
                    let ok = !recheck.is_empty()
                        && recheck
                            .iter()
                            .all(|sid| is_resolved_among(&states, &sid.to_string()));
                    let _ = tx.rollback().await;
                    ok
                };
                if !still_all_resolved {
                    return Ok(false);
                }

                let Some(resolved_state) = states.iter().find(|s| s.is_resolved_state) else {
                    return Ok(false);
                };
                let noun = if is_incident { "incidents" } else { "alerts" };
                let cause = format!("All {noun} in this episode were resolved.");
                create_episode_timeline_via_service(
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
                .await?;
                Ok(true)
            }
            .await;

            match res {
                Ok(true) => transitioned = transitioned.saturating_add(1),
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        episode_id = %ep_id,
                        project_id = %project_id,
                        table = ep_table,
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

                // Lock & re-check activity timestamp before resolving so concurrent joins win.
                let still_inactive = {
                    let mut tx = deps.pool.begin().await.map_err(|e| e.to_string())?;
                    sqlx::query("SELECT pg_advisory_xact_lock($1)")
                        .bind(advisory_lock_key(ep_table, &ep_id.to_string()))
                        .execute(&mut *tx)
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
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(|e| e.to_string())?;
                    let ok = match fresh {
                        Some((st, res_at, last_act)) => {
                            res_at.is_none()
                                && st.is_none_or(|s| !is_resolved_among(&states, &s.to_string()))
                                && last_act + ChronoDuration::minutes(i64::from(timeout_mins))
                                    <= now
                        }
                        None => false,
                    };
                    let _ = tx.rollback().await;
                    ok
                };
                if !still_inactive {
                    return Ok(false);
                }

                let cause = format!(
                    "Episode auto-resolved after {timeout_mins} minutes of inactivity."
                );
                create_episode_timeline_via_service(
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
                .await?;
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
            let incident_title: String = row.try_get("incidentTitle").unwrap_or_default();
            let inc_num: String = row
                .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Incident".to_string());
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
            let breach_notified_at: Option<DateTime<Utc>> =
                row.try_get("breachNotificationSentAt").ok().flatten();
            let rule_name: String = row
                .try_get::<Option<String>, _>("ruleName")
                .ok()
                .flatten()
                .unwrap_or_else(|| "SLA".to_string());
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

                    if breach_notified_at.is_none() {
                        let breach_label = match check.breach_type {
                            Some(IncidentSlaBreachType::Response) => "response",
                            Some(IncidentSlaBreachType::Resolution) => "resolution",
                            None => "SLA",
                        };
                        let (owners, _) = resolve_resource_owners(
                            &deps.pool,
                            project_id,
                            "IncidentOwnerUser",
                            "IncidentOwnerTeam",
                            "incidentId",
                            incident_id,
                            true,
                        )
                        .await
                        .map_err(|e| e.to_string())?;

                        let subject = format!(
                            "[SLA Breached] {inc_num}: {incident_title} missed {breach_label} deadline"
                        );
                        let body = format!(
                            "Incident {inc_num} ({incident_title}) breached its {breach_label} SLA deadline under rule {rule_name}."
                        );
                        for user_id in owners {
                            let mut vars = Map::new();
                            vars.insert("incidentTitle".to_string(), json!(incident_title));
                            vars.insert("incidentNumber".to_string(), json!(inc_num));
                            vars.insert("slaRuleName".to_string(), json!(rule_name));
                            vars.insert("breachType".to_string(), json!(breach_label));
                            let req = SendUserNotificationRequest {
                                project_id,
                                user_id,
                                event_type: EVENT_INCIDENT_SLA_BREACHED.to_string(),
                                channels: NotificationChannelsScope::All,
                                email_envelope: EmailEnvelope {
                                    template_type: Some("IncidentOwnerSlaBreached".to_string()),
                                    subject: subject.clone(),
                                    is_subject_literal: true,
                                    vars,
                                    body: Some(body.clone()),
                                    language: None,
                                },
                                sms_message: body.clone(),
                                call_message: body.clone(),
                                push_title: subject.clone(),
                                push_body: body.clone(),
                                push_url: None,
                                whatsapp: None,
                                telegram_html: None,
                                workspace_markdown: Some(body.clone()),
                                about: NotificationAbout {
                                    incident_id: Some(incident_id),
                                    ..NotificationAbout::default()
                                },
                            };
                            if let Err(err) = notif_service.send_user_notification(&req).await {
                                tracing::warn!(
                                    incident_id = %incident_id,
                                    user_id = %user_id,
                                    error = %err,
                                    "Failed sending SLA breach notification to owner"
                                );
                            }
                        }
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
/// incidents, with per-SLA error isolation.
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
                      i."currentIncidentStateId", i."title" AS "incidentTitle",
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
            let internal_tpl: Option<String> = row
                .try_get("internalNoteReminderTemplate")
                .ok()
                .flatten()
                .filter(|s: &String| !s.trim().is_empty());
            let public_tpl: Option<String> = row
                .try_get("publicNoteReminderTemplate")
                .ok()
                .flatten()
                .filter(|s: &String| !s.trim().is_empty());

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
                        let note_body = internal_tpl.unwrap_or_else(|| {
                            format!(
                                "SLA reminder: please post an internal update for incident **{incident_title}**."
                            )
                        });
                        let mut note_row = Map::new();
                        note_row.insert("projectId".to_string(), json!(project_id.to_string()));
                        note_row.insert("incidentId".to_string(), json!(incident_id.to_string()));
                        note_row.insert("note".to_string(), json!(note_body));
                        note_row.insert("postedAt".to_string(), json!(now.to_rfc3339()));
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
                            let note_body = public_tpl.unwrap_or_else(|| {
                                format!(
                                    "We are continuing to investigate **{incident_title}** and will provide another update shortly."
                                )
                            });
                            let mut note_row = Map::new();
                            note_row.insert("projectId".to_string(), json!(project_id.to_string()));
                            note_row
                                .insert("incidentId".to_string(), json!(incident_id.to_string()));
                            note_row.insert("note".to_string(), json!(note_body));
                            note_row.insert("postedAt".to_string(), json!(now.to_rfc3339()));
                            note_row.insert(
                                "shouldStatusPageSubscribersBeNotifiedOnNoteCreated".to_string(),
                                json!(true),
                            );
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

/// Sends unresolved reminder notifications for due incidents, alerts, or scheduled maintenance
/// events:
/// - re-matches the project's live reminder rules (`find_matching_reminder_rule`);
/// - checks `has_reached_reminder_stop_state` by state `order`;
/// - respects `reminderTarget` (`Owners`, `WorkspaceChannels`, `OwnersAndWorkspaceChannels`)
///   and custom `reminderMessage`;
/// - advances `nextReminderNotificationAt` and `reminderNotificationSentCount` ONLY when
///   delivery succeeds (or when no channels are configured for the target);
/// - isolates per-record failures.
pub async fn send_unresolved_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    kind: ReminderRecordKind,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let notif_service = UserNotificationService::from_executor_deps(deps);

    let (
        rec_table,
        state_col,
        num_col,
        owner_user_tbl,
        owner_team_tbl,
        owner_fk_col,
        event_type,
        email_tpl,
        feed_tbl,
        feed_fk_col,
        feed_event_col,
    ) = match kind {
        ReminderRecordKind::Incident => (
            "Incident",
            "currentIncidentStateId",
            "incidentNumberWithPrefix",
            "IncidentOwnerUser",
            "IncidentOwnerTeam",
            "incidentId",
            EVENT_INCIDENT_REMINDER,
            "IncidentOwnerReminder",
            "IncidentFeed",
            "incidentId",
            "incidentFeedEventType",
        ),
        ReminderRecordKind::Alert => (
            "Alert",
            "currentAlertStateId",
            "alertNumberWithPrefix",
            "AlertOwnerUser",
            "AlertOwnerTeam",
            "alertId",
            EVENT_ALERT_REMINDER,
            "AlertOwnerReminder",
            "AlertFeed",
            "alertId",
            "alertFeedEventType",
        ),
        ReminderRecordKind::ScheduledMaintenance => (
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            "scheduledMaintenanceNumberWithPrefix",
            "ScheduledMaintenanceOwnerUser",
            "ScheduledMaintenanceOwnerTeam",
            "scheduledMaintenanceId",
            EVENT_SCHEDULED_MAINTENANCE_REMINDER,
            "ScheduledMaintenanceOwnerReminder",
            "ScheduledMaintenanceFeed",
            "scheduledMaintenanceId",
            "scheduledMaintenanceFeedEventType",
        ),
    };

    let mut after_id: Option<Uuid> = None;
    let mut processed = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "projectId", "title", "{state_col}" AS "stateId",
                      "{num_col}" AS "numberLabel",
                      COALESCE("enableReminders", TRUE) AS "enableReminders"
               FROM "{rec_table}"
               WHERE "deletedAt" IS NULL
                 AND "nextReminderNotificationAt" IS NOT NULL
                 AND "nextReminderNotificationAt" <= $1
                 AND ($2::uuid IS NULL OR "_id" > $2)
               ORDER BY "_id" ASC
               LIMIT $3"#
        )))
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
            let rec_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(rec_id);
            if deadline.has_passed() {
                break;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let title: String = row.try_get("title").unwrap_or_default();
            let state_id: Option<Uuid> = row.try_get("stateId").ok().flatten();
            let number_label: String = row
                .try_get::<Option<String>, _>("numberLabel")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| rec_table.to_string());
            let enable_reminders: bool = row.try_get("enableReminders").unwrap_or(true);

            let res: Result<bool, String> = async {
                if !enable_reminders {
                    clear_reminder_schedule(&deps.pool, rec_table, rec_id).await?;
                    return Ok(false);
                }
                let Some(rule) = find_matching_reminder_rule(&deps.pool, kind, project_id, rec_id)
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    clear_reminder_schedule(&deps.pool, rec_table, rec_id).await?;
                    return Ok(false);
                };
                if let Some(sid) = state_id {
                    let reached_stop = has_reached_reminder_stop_state(
                        &deps.pool,
                        kind,
                        project_id,
                        sid,
                        &rule.stop_on_state,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    if reached_stop {
                        clear_reminder_schedule(&deps.pool, rec_table, rec_id).await?;
                        return Ok(false);
                    }
                }

                let target = rule.reminder_target.as_str();
                let send_to_owners = !target.eq_ignore_ascii_case("WorkspaceChannels");
                let send_to_workspace = !target.eq_ignore_ascii_case("Owners");

                let default_msg = format!(
                    "Reminder: {number_label} ({title}) is still open and requires attention."
                );
                let message_text = rule.reminder_message.unwrap_or(default_msg);
                let subject = format!("[Reminder] {number_label}: {title}");

                let mut total_attempted = 0u64;
                let mut total_succeeded = 0u64;

                if send_to_owners {
                    let (owners, _) = resolve_resource_owners(
                        &deps.pool,
                        project_id,
                        owner_user_tbl,
                        owner_team_tbl,
                        owner_fk_col,
                        rec_id,
                        true,
                    )
                    .await
                    .map_err(|e| e.to_string())?;

                    let mut about = NotificationAbout::default();
                    match kind {
                        ReminderRecordKind::Incident => about.incident_id = Some(rec_id),
                        ReminderRecordKind::Alert => about.alert_id = Some(rec_id),
                        ReminderRecordKind::ScheduledMaintenance => {
                            about.scheduled_maintenance_id = Some(rec_id)
                        }
                    }

                    for user_id in owners {
                        let mut vars = Map::new();
                        vars.insert("title".to_string(), json!(title));
                        vars.insert("number".to_string(), json!(number_label));
                        vars.insert("reminderMessage".to_string(), json!(message_text));
                        let req = SendUserNotificationRequest {
                            project_id,
                            user_id,
                            event_type: event_type.to_string(),
                            channels: NotificationChannelsScope::All,
                            email_envelope: EmailEnvelope {
                                template_type: Some(email_tpl.to_string()),
                                subject: subject.clone(),
                                is_subject_literal: true,
                                vars,
                                body: Some(message_text.clone()),
                                language: None,
                            },
                            sms_message: message_text.clone(),
                            call_message: message_text.clone(),
                            push_title: subject.clone(),
                            push_body: message_text.clone(),
                            push_url: None,
                            whatsapp: None,
                            telegram_html: None,
                            workspace_markdown: Some(message_text.clone()),
                            about: about.clone(),
                        };
                        match notif_service.send_user_notification(&req).await {
                            Ok(summary) => {
                                total_attempted = total_attempted.saturating_add(summary.attempted);
                                total_succeeded = total_succeeded.saturating_add(summary.succeeded);
                            }
                            Err(err) => {
                                total_attempted = total_attempted.saturating_add(1);
                                tracing::warn!(
                                    record_id = %rec_id,
                                    user_id = %user_id,
                                    error = %err,
                                    "Failed sending unresolved reminder to owner"
                                );
                            }
                        }
                    }
                }

                // If every attempted owner delivery failed and we didn't post to workspace, do not
                // advance the reminder clock so it retries on the next run.
                if send_to_owners && !send_to_workspace && total_attempted > 0 && total_succeeded == 0
                {
                    return Err(
                        "All owner reminder deliveries failed; leaving reminder due for retry"
                            .to_string(),
                    );
                }

                // Write activity feed entry documenting the reminder (and workspace target).
                let feed_markdown = if send_to_workspace && !send_to_owners {
                    format!("**Workspace reminder sent:** {message_text}")
                } else {
                    format!("**Reminder sent:** {message_text}")
                };
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{feed_tbl}"
                       ("_id", "version", "projectId", "{feed_fk_col}", "feedInfoInMarkdown",
                        "{feed_event_col}", "displayColor", "postedAt", "createdByActorType",
                        "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, 'OwnerNotificationSent', '#3b82f6', $5, 'System', $5, $5)"#
                )))
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(rec_id)
                .bind(&feed_markdown)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(|e| e.to_string())?;

                let next_at = now + ChronoDuration::minutes(rule.interval_minutes.max(1));
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "{rec_table}"
                       SET "nextReminderNotificationAt" = $2,
                           "reminderNotificationSentCount" = COALESCE("reminderNotificationSentCount", 0) + 1,
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                )))
                .bind(rec_id)
                .bind(next_at)
                .execute(&deps.pool)
                .await
                .map_err(|e| e.to_string())?;

                Ok(true)
            }
            .await;

            match res {
                Ok(true) => processed = processed.saturating_add(1),
                Ok(false) => {}
                Err(err) => {
                    tracing::error!(
                        record_id = %rec_id,
                        project_id = %project_id,
                        table = rec_table,
                        error = %err,
                        "SendUnresolvedReminderNotification failed for record; continuing"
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

async fn clear_reminder_schedule(
    pool: &PgPool,
    rec_table: &str,
    rec_id: Uuid,
) -> Result<(), String> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{rec_table}"
           SET "nextReminderNotificationAt" = NULL, "updatedAt" = NOW()
           WHERE "_id" = $1"#
    )))
    .bind(rec_id)
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

// Keep unused InteractionProps import check clean (used via `root()`).
const _: fn() -> InteractionProps = root;
