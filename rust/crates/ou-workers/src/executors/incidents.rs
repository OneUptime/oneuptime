//! Production executors for incident, alert, episode, alert-incident rule,
//! incident SLA, and postmortem worker jobs (7 domains, 20 core jobs).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::status_page_subscribers::{
    run_subscriber_notification_job, SubscriberNotificationJobKind,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, UserWhatsAppPayload, EVENT_POSTMORTEM_MENTION,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::whatsapp_templates::{
    build_whatsapp_template_message, clean_whatsapp_record_number, WhatsAppTemplateId,
};
use ou_realtime::postmortem::{
    PgPostmortemDocumentStore, PostmortemDocumentStore, PostmortemMentionDispatch,
    PostmortemMentionNotifier, MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
    POSTMORTEM_EDITING_SESSION_IDLE_MS, POSTMORTEM_WRITE_BACK_MAX_WAIT_MS,
};
use serde_json::{Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const RETENTION_BATCH_SIZE: i64 = 100;
const MAX_RETENTION_BATCHES_PER_PROJECT: usize = 50;
const RETENTION_PROJECTS_PER_PAGE: i64 = 100;
const RETENTION_TIME_BUDGET: StdDuration = StdDuration::from_secs(10 * 60);
const RETENTION_CURSOR_TTL: StdDuration = StdDuration::from_secs(30 * 24 * 60 * 60);
const EPISODE_PAGE_SIZE: i64 = 200;
const POSTMORTEM_COMMENT_MENTION_BATCH: i64 = 200;
const POSTMORTEM_EXCERPT_MAX_CHARS: usize = 280;
const EPISODE_LOCK_TTL: StdDuration = StdDuration::from_secs(30);

/// Registers executors for [`JobDomain::Incident`], [`JobDomain::Alert`],
/// [`JobDomain::AlertEpisode`], [`JobDomain::IncidentEpisode`],
/// [`JobDomain::AlertIncidentRule`], [`JobDomain::IncidentSla`], and
/// [`JobDomain::Postmortem`].
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(IncidentsExecutor { deps: deps.clone() });
    for domain in [
        JobDomain::Incident,
        JobDomain::Alert,
        JobDomain::AlertEpisode,
        JobDomain::IncidentEpisode,
        JobDomain::AlertIncidentRule,
        JobDomain::IncidentSla,
        JobDomain::Postmortem,
    ] {
        registry.register_domain(domain, Arc::clone(&executor));
    }
}

/// Executes incident, alert, episode, SLA, postmortem, and subscriber notification jobs.
#[derive(Debug, Clone)]
pub struct IncidentsExecutor {
    deps: ExecutorDeps,
}

impl IncidentsExecutor {
    /// Creates an [`IncidentsExecutor`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for IncidentsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            "Incident:DeleteResolvedIncidents" => {
                delete_resolved_incidents(&self.deps, &ctx.deadline).await?
            }
            "Alert:DeleteResolvedAlerts" => {
                delete_resolved_alerts(&self.deps, &ctx.deadline).await?
            }
            "AlertEpisode:AutoResolve" => {
                auto_resolve_alert_episodes(&self.deps, &ctx.deadline).await?
            }
            "AlertEpisode:ResolveInactiveEpisodes" => {
                resolve_inactive_alert_episodes(&self.deps, &ctx.deadline).await?
            }
            "IncidentEpisode:AutoResolve" => {
                auto_resolve_incident_episodes(&self.deps, &ctx.deadline).await?
            }
            "IncidentEpisode:ResolveInactiveEpisodes" => {
                resolve_inactive_incident_episodes(&self.deps, &ctx.deadline).await?
            }
            "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp" => {
                declare_incidents_when_wait_is_up(&self.deps, &ctx.deadline).await?
            }
            "IncidentSla:CheckSlaBreaches" => check_sla_breaches(&self.deps, &ctx.deadline).await?,
            "IncidentSla:SendNoteReminders" => {
                send_sla_note_reminders(&self.deps, &ctx.deadline).await?
            }
            "PostmortemDocument:Settle" => {
                settle_postmortem_documents(&self.deps, &ctx.deadline).await?
            }
            "PostmortemComment:SendMentionNotifications" => {
                send_postmortem_mention_notifications(&self.deps, &ctx.deadline).await?
            }
            "Incident:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::IncidentCreated,
                )
                .await?
            }
            "Incident:SendPostmortemNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::IncidentPostmortemPublished,
                )
                .await?
            }
            "IncidentPublicNote:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::IncidentNoteCreated,
                )
                .await?
            }
            "IncidentPublicNote:SendUpdateNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::IncidentNoteUpdated,
                )
                .await?
            }
            "IncidentStateTimeline:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::IncidentStateChanged,
                )
                .await?
            }
            "IncidentEpisode:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::EpisodeCreated,
                )
                .await?
            }
            "IncidentEpisodePublicNote:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::EpisodeNoteCreated,
                )
                .await?
            }
            "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::EpisodeNoteUpdated,
                )
                .await?
            }
            "IncidentEpisodeStateTimeline:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::EpisodeStateChanged,
                )
                .await?
            }
            _ => {
                return Err(HandlerError::Failed(format!(
                    "IncidentsExecutor received unexpected job {}",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResolvedRetentionKind {
    Incident,
    Alert,
}

fn parse_uuid_array_json(value: Option<&Value>) -> Vec<Uuid> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(id) = item.as_str().and_then(|s| Uuid::parse_str(s.trim()).ok()) {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

async fn read_server_max_retention_days(
    pool: &sqlx::PgPool,
    kind: ResolvedRetentionKind,
) -> Result<Option<i64>, HandlerError> {
    let col = match kind {
        ResolvedRetentionKind::Incident => "maxIncidentRetentionInDays",
        ResolvedRetentionKind::Alert => "maxAlertRetentionInDays",
    };
    let sql = format!(
        r#"SELECT "{col}" FROM "GlobalConfig" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#
    );
    let raw: Option<Option<i32>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(Uuid::nil())
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
    Ok(raw.flatten().filter(|&v| v > 0).map(i64::from))
}

async fn resolved_state_ids_for_project(
    pool: &sqlx::PgPool,
    kind: ResolvedRetentionKind,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let state_table = match kind {
        ResolvedRetentionKind::Incident => "IncidentState",
        ResolvedRetentionKind::Alert => "AlertState",
    };
    // Match Node's Common/Utils/ResolvedState: the resolved state and any state
    // placed after it (e.g. a later "Closed" state).
    let sql = format!(
        r#"WITH resolved_floor AS (
               SELECT MIN("order") AS min_order
               FROM "{state_table}"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isResolvedState" = TRUE
           )
           SELECT s."_id"
           FROM "{state_table}" AS s, resolved_floor AS rf
           WHERE s."projectId" = $1
             AND s."deletedAt" IS NULL
             AND rf.min_order IS NOT NULL
             AND (s."isResolvedState" = TRUE OR s."order" >= rf.min_order)
           ORDER BY s."order" ASC, s."_id" ASC"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_all(pool)
        .await
}

async fn kept_postmortem_status_ids_for_project(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    keep_completed: bool,
    chosen_ids: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    if !keep_completed {
        return Ok(Vec::new());
    }
    if !chosen_ids.is_empty() {
        return Ok(chosen_ids.to_vec());
    }
    sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentPostmortemStatus"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isCompletedStatus" = TRUE
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

/// Hard-deletes resolved incidents or alerts (and their emptied resolved episodes)
/// matching Node's `ResolvedRecordRetention.ts` (`#14397` Finding 3):
/// - honors `GlobalConfig.maxIncidentRetentionInDays` / `maxAlertRetentionInDays`;
/// - counts resolution age from the state timeline (`startsAt`), not `updatedAt`;
/// - includes the project's resolved state and any later state (e.g. "Closed");
/// - keeps incidents whose `postmortemStatusId` is in the project's kept / completed
///   postmortem statuses when `keepIncidentsWithCompletedPostmortem` is on;
/// - keeps members of open or recently resolved episodes, and alerts linked to live incidents;
/// - hard-deletes in bounded batches of 100 (up to 50 batches per project).
async fn purge_resolved_records(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    kind: ResolvedRetentionKind,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let started_at = Instant::now();
    let is_out_of_time = || deadline.has_passed() || started_at.elapsed() >= RETENTION_TIME_BUDGET;
    let now = Utc::now();
    let server_max = read_server_max_retention_days(&deps.pool, kind).await?;
    let mut total_deleted = 0u64;

    let (
        cursor_kind,
        retention_col,
        record_table,
        state_col,
        timeline_table,
        timeline_record_col,
        member_table,
        member_record_col,
        member_episode_col,
        episode_table,
        episode_state_col,
        episode_count_col,
        episode_timeline_table,
        episode_timeline_col,
    ) = match kind {
        ResolvedRetentionKind::Incident => (
            "incident",
            "incidentRetentionInDays",
            "Incident",
            "currentIncidentStateId",
            "IncidentStateTimeline",
            "incidentId",
            "IncidentEpisodeMember",
            "incidentId",
            "incidentEpisodeId",
            "IncidentEpisode",
            "currentIncidentStateId",
            "incidentCount",
            "IncidentEpisodeStateTimeline",
            "incidentEpisodeId",
        ),
        ResolvedRetentionKind::Alert => (
            "alert",
            "alertRetentionInDays",
            "Alert",
            "currentAlertStateId",
            "AlertStateTimeline",
            "alertId",
            "AlertEpisodeMember",
            "alertId",
            "alertEpisodeId",
            "AlertEpisode",
            "currentAlertStateId",
            "alertCount",
            "AlertEpisodeStateTimeline",
            "alertEpisodeId",
        ),
    };

    // Resume after the last project started by the previous run, wrapping around
    // so projects later in UUID order are never starved on large installs (`#8896`).
    let cursor_key = format!("resolved-record-retention-cursor:{cursor_kind}");
    let stopped_at: Option<Uuid> = match deps.cache.get(&cursor_key).await {
        Ok(Some(raw)) => Uuid::parse_str(raw.trim()).ok(),
        Ok(None) => None,
        Err(err) => {
            tracing::debug!(
                cursor_key,
                error = %err,
                "Resolved record retention could not read cursor from cache; starting from first project"
            );
            None
        }
    };
    let legs: Vec<(Option<Uuid>, Option<Uuid>)> = match stopped_at {
        Some(cursor) => vec![(Some(cursor), None), (None, Some(cursor))],
        None => vec![(None, None)],
    };

    'legs: for (leg_after, leg_through) in legs {
        let mut after_project_id = leg_after;
        loop {
            if is_out_of_time() {
                break 'legs;
            }
            let proj_sql = if server_max.is_some() {
                format!(
                    r#"SELECT p."_id",
                              p."{retention_col}" AS retention_days,
                              COALESCE(p."keepIncidentsWithCompletedPostmortem", TRUE) AS keep_pm,
                              p."keepIncidentsInPostmortemStatusIds" AS kept_pm_ids
                       FROM "Project" AS p
                       WHERE p."deletedAt" IS NULL
                         AND ($1::uuid IS NULL OR p."_id" > $1)
                         AND ($2::uuid IS NULL OR p."_id" <= $2)
                       ORDER BY p."_id" ASC
                       LIMIT $3"#
                )
            } else {
                format!(
                    r#"SELECT p."_id",
                              p."{retention_col}" AS retention_days,
                              COALESCE(p."keepIncidentsWithCompletedPostmortem", TRUE) AS keep_pm,
                              p."keepIncidentsInPostmortemStatusIds" AS kept_pm_ids
                       FROM "Project" AS p
                       WHERE p."deletedAt" IS NULL
                         AND p."{retention_col}" IS NOT NULL
                         AND p."{retention_col}" >= 1
                         AND ($1::uuid IS NULL OR p."_id" > $1)
                         AND ($2::uuid IS NULL OR p."_id" <= $2)
                       ORDER BY p."_id" ASC
                       LIMIT $3"#
                )
            };

            let projects = sqlx::query(sqlx::AssertSqlSafe(proj_sql.as_str()))
                .bind(after_project_id)
                .bind(leg_through)
                .bind(RETENTION_PROJECTS_PER_PAGE)
                .fetch_all(&deps.pool)
                .await
                .map_err(failed)?;

            if projects.is_empty() {
                break;
            }
            let page_len = projects.len();

            for proj_row in &projects {
                let project_id: Uuid = proj_row.try_get("_id").map_err(failed)?;
                after_project_id = Some(project_id);
                if is_out_of_time() {
                    break 'legs;
                }
                let project_days: Option<i64> = proj_row
                    .try_get::<Option<i32>, _>("retention_days")
                    .ok()
                    .flatten()
                    .filter(|&v| v > 0)
                    .map(i64::from);
                let effective_days = match (project_days, server_max) {
                    (Some(p), Some(m)) => p.min(m),
                    (Some(p), None) => p,
                    (None, Some(m)) => m,
                    (None, None) => continue,
                };
                if effective_days < 1 {
                    continue;
                }

                // Persist cursor as each project starts (matching Node `ResolvedRecordRetention.ts`).
                if let Err(err) = deps
                    .cache
                    .set(&cursor_key, project_id.to_string(), RETENTION_CURSOR_TTL)
                    .await
                {
                    tracing::debug!(
                        cursor_key,
                        %project_id,
                        error = %err,
                        "Resolved record retention could not save cursor to cache"
                    );
                }

                let resolved_states = match resolved_state_ids_for_project(
                    &deps.pool, kind, project_id,
                )
                .await
                {
                    Ok(s) => s,
                    Err(err) => {
                        tracing::error!(
                            project_id = %project_id,
                            error = %err,
                            "Resolved record retention failed to load resolved states; skipping project"
                        );
                        continue;
                    }
                };
                if resolved_states.is_empty() {
                    continue;
                }

                let keep_completed: bool = proj_row.try_get("keep_pm").unwrap_or(true);
                let chosen_pm_val: Option<Value> = proj_row.try_get("kept_pm_ids").ok().flatten();
                let chosen_pm_ids = parse_uuid_array_json(chosen_pm_val.as_ref());
                let kept_pm_ids = if kind == ResolvedRetentionKind::Incident {
                    match kept_postmortem_status_ids_for_project(
                        &deps.pool,
                        project_id,
                        keep_completed,
                        &chosen_pm_ids,
                    )
                    .await
                    {
                        Ok(ids) => ids,
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                error = %err,
                                "Resolved incident retention failed to load postmortem statuses; skipping project"
                            );
                            continue;
                        }
                    }
                } else {
                    Vec::new()
                };

                let cutoff = now - ChronoDuration::days(effective_days);
                let mut touched_episode_ids: HashSet<Uuid> = HashSet::new();

                // 1. Delete due resolved records in bounded batches of 100 (up to 50 batches).
                for batch in 0..MAX_RETENTION_BATCHES_PER_PROJECT {
                    if batch > 0 && is_out_of_time() {
                        break;
                    }
                    let extra_filter = match kind {
                        ResolvedRetentionKind::Incident if !kept_pm_ids.is_empty() => {
                            r#"AND (r."postmortemStatusId" IS NULL OR NOT (r."postmortemStatusId" = ANY($5::uuid[])))"#
                        }
                        ResolvedRetentionKind::Alert => {
                            r#"AND NOT EXISTS (
                                   SELECT 1
                                   FROM "IncidentAlert" AS l
                                   INNER JOIN "Incident" AS inc ON inc."_id" = l."incidentId"
                                   WHERE l."alertId" = r."_id"
                                     AND l."deletedAt" IS NULL
                                     AND inc."deletedAt" IS NULL
                               )"#
                        }
                        ResolvedRetentionKind::Incident => "",
                    };

                    let select_sql = format!(
                        r#"SELECT r."_id"
                           FROM "{record_table}" AS r
                           WHERE r."projectId" = $1
                             AND r."deletedAt" IS NULL
                             AND r."{state_col}" = ANY($2::uuid[])
                             AND r."createdAt" < $3
                             AND NOT EXISTS (
                                 SELECT 1
                                 FROM "{timeline_table}" AS t
                                 WHERE t."{timeline_record_col}" = r."_id"
                                   AND t."deletedAt" IS NULL
                                   AND t."startsAt" >= $3
                             )
                             AND NOT EXISTS (
                                 SELECT 1
                                 FROM "{member_table}" AS m
                                 INNER JOIN "{episode_table}" AS e ON e."_id" = m."{member_episode_col}"
                                 WHERE m."{member_record_col}" = r."_id"
                                   AND m."deletedAt" IS NULL
                                   AND e."deletedAt" IS NULL
                                   AND (e."resolvedAt" IS NULL OR e."resolvedAt" >= $3)
                             )
                             {extra_filter}
                           LIMIT $4"#
                    );

                    let due_ids_res: Result<Vec<Uuid>, sqlx::Error> =
                        if kind == ResolvedRetentionKind::Incident && !kept_pm_ids.is_empty() {
                            sqlx::query_scalar(sqlx::AssertSqlSafe(select_sql.as_str()))
                                .bind(project_id)
                                .bind(&resolved_states)
                                .bind(cutoff)
                                .bind(RETENTION_BATCH_SIZE)
                                .bind(&kept_pm_ids)
                                .fetch_all(&deps.pool)
                                .await
                        } else {
                            sqlx::query_scalar(sqlx::AssertSqlSafe(select_sql.as_str()))
                                .bind(project_id)
                                .bind(&resolved_states)
                                .bind(cutoff)
                                .bind(RETENTION_BATCH_SIZE)
                                .fetch_all(&deps.pool)
                                .await
                        };

                    let due_ids = match due_ids_res {
                        Ok(ids) => ids,
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                table = record_table,
                                error = %err,
                                "Resolved record retention select failed; skipping remaining batches for project"
                            );
                            break;
                        }
                    };

                    if due_ids.is_empty() {
                        break;
                    }
                    let fetched_len = due_ids.len();

                    // Track episodes whose members are being deleted so surviving
                    // episodes get their member counts refreshed afterwards.
                    let ep_of_records_sql = format!(
                        r#"SELECT DISTINCT m."{member_episode_col}"
                           FROM "{member_table}" AS m
                           WHERE m."{member_record_col}" = ANY($1::uuid[])
                             AND m."deletedAt" IS NULL"#
                    );
                    match sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(
                        ep_of_records_sql.as_str(),
                    ))
                    .bind(&due_ids)
                    .fetch_all(&deps.pool)
                    .await
                    {
                        Ok(ep_ids) => touched_episode_ids.extend(ep_ids),
                        Err(err) => {
                            tracing::warn!(
                                project_id = %project_id,
                                table = member_table,
                                error = %err,
                                "Resolved record retention failed to look up episodes of deleted records"
                            );
                        }
                    }

                    let del_sql = format!(
                        r#"DELETE FROM "{record_table}"
                           WHERE "_id" = ANY($1::uuid[])
                             AND "projectId" = $2
                             AND "{state_col}" = ANY($3::uuid[])"#
                    );
                    let deleted = match sqlx::query(sqlx::AssertSqlSafe(del_sql.as_str()))
                        .bind(&due_ids)
                        .bind(project_id)
                        .bind(&resolved_states)
                        .execute(&deps.pool)
                        .await
                    {
                        Ok(res) => res.rows_affected(),
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                table = record_table,
                                error = %err,
                                "Resolved record retention delete failed; skipping remaining batches for project"
                            );
                            break;
                        }
                    };
                    total_deleted = total_deleted.saturating_add(deleted);

                    if i64::try_from(fetched_len).unwrap_or(0) < RETENTION_BATCH_SIZE
                        || deleted == 0
                    {
                        break;
                    }
                }

                // 2. Delete emptied resolved episodes older than cutoff.
                let mut deleted_episode_ids: HashSet<Uuid> = HashSet::new();
                for _ in 0..MAX_RETENTION_BATCHES_PER_PROJECT {
                    if is_out_of_time() {
                        break;
                    }
                    let ep_pm_filter = if kind == ResolvedRetentionKind::Incident && keep_completed
                    {
                        r#"AND COALESCE(btrim(e."postmortemNote"), '') = ''"#
                    } else {
                        ""
                    };
                    let ep_select_sql = format!(
                        r#"SELECT e."_id"
                           FROM "{episode_table}" AS e
                           WHERE e."projectId" = $1
                             AND e."deletedAt" IS NULL
                             AND e."{episode_state_col}" = ANY($2::uuid[])
                             AND e."resolvedAt" IS NOT NULL
                             AND e."resolvedAt" < $3
                             AND e."createdAt" < $3
                             AND NOT EXISTS (
                                 SELECT 1
                                 FROM "{episode_timeline_table}" AS t
                                 WHERE t."{episode_timeline_col}" = e."_id"
                                   AND t."deletedAt" IS NULL
                                   AND t."startsAt" >= $3
                             )
                             AND NOT EXISTS (
                                 SELECT 1
                                 FROM "{member_table}" AS m
                                 WHERE m."{member_episode_col}" = e."_id"
                                   AND m."deletedAt" IS NULL
                             )
                             {ep_pm_filter}
                           LIMIT $4"#
                    );
                    let ep_ids = match sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(
                        ep_select_sql.as_str(),
                    ))
                    .bind(project_id)
                    .bind(&resolved_states)
                    .bind(cutoff)
                    .bind(RETENTION_BATCH_SIZE)
                    .fetch_all(&deps.pool)
                    .await
                    {
                        Ok(ids) => ids,
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                table = episode_table,
                                error = %err,
                                "Resolved episode retention select failed"
                            );
                            break;
                        }
                    };
                    if ep_ids.is_empty() {
                        break;
                    }
                    let fetched_len = ep_ids.len();
                    let ep_del_sql = format!(
                        r#"DELETE FROM "{episode_table}"
                           WHERE "_id" = ANY($1::uuid[])
                             AND "projectId" = $2
                             AND "{episode_state_col}" = ANY($3::uuid[])"#
                    );
                    let deleted = match sqlx::query(sqlx::AssertSqlSafe(ep_del_sql.as_str()))
                        .bind(&ep_ids)
                        .bind(project_id)
                        .bind(&resolved_states)
                        .execute(&deps.pool)
                        .await
                    {
                        Ok(res) => res.rows_affected(),
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                table = episode_table,
                                error = %err,
                                "Resolved episode retention delete failed"
                            );
                            break;
                        }
                    };
                    total_deleted = total_deleted.saturating_add(deleted);
                    deleted_episode_ids.extend(ep_ids);
                    if i64::try_from(fetched_len).unwrap_or(0) < RETENTION_BATCH_SIZE
                        || deleted == 0
                    {
                        break;
                    }
                }

                // 3. Refresh member counts on surviving episodes that lost members.
                let surviving_ep_ids: Vec<Uuid> = touched_episode_ids
                    .into_iter()
                    .filter(|id| !deleted_episode_ids.contains(id))
                    .collect();
                if !surviving_ep_ids.is_empty() {
                    let refresh_sql = format!(
                        r#"UPDATE "{episode_table}" AS e
                           SET "{episode_count_col}" = (
                                   SELECT COUNT(*)::int
                                   FROM "{member_table}" AS m
                                   WHERE m."{member_episode_col}" = e."_id"
                                     AND m."deletedAt" IS NULL
                               ),
                               "updatedAt" = NOW()
                           WHERE e."_id" = ANY($1::uuid[])
                             AND e."projectId" = $2
                             AND e."deletedAt" IS NULL"#
                    );
                    if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(refresh_sql.as_str()))
                        .bind(&surviving_ep_ids)
                        .bind(project_id)
                        .execute(&deps.pool)
                        .await
                    {
                        tracing::error!(
                            project_id = %project_id,
                            table = episode_table,
                            count = surviving_ep_ids.len(),
                            error = %err,
                            "Resolved record retention failed to refresh surviving episode member counts"
                        );
                    }
                }
            }

            if i64::try_from(page_len).unwrap_or(0) < RETENTION_PROJECTS_PER_PAGE {
                break;
            }
        }
    }

    Ok(total_deleted)
}

/// Hard-deletes resolved incidents past each project's effective retention.
async fn delete_resolved_incidents(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    purge_resolved_records(deps, deadline, ResolvedRetentionKind::Incident).await
}

/// Hard-deletes resolved alerts past each project's effective retention.
async fn delete_resolved_alerts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    purge_resolved_records(deps, deadline, ResolvedRetentionKind::Alert).await
}

/// Counts total, unresolved, and unacknowledged active members per episode.
#[derive(Debug, Default, Clone, Copy)]
struct EpisodeMemberCounts {
    member_count: i64,
    unresolved_count: i64,
    unacknowledged_count: i64,
}

async fn fetch_alert_episode_member_counts(
    pool: &sqlx::PgPool,
    episode_ids: &[Uuid],
) -> Result<HashMap<Uuid, EpisodeMemberCounts>, HandlerError> {
    if episode_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT m."alertEpisodeId" AS "episodeId",
                  COUNT(*)::bigint AS "memberCount",
                  COUNT(*) FILTER (WHERE COALESCE(st."isResolvedState", FALSE) = FALSE)::bigint AS "unresolvedCount",
                  COUNT(*) FILTER (
                      WHERE COALESCE(st."isAcknowledgedState", FALSE) = FALSE
                        AND COALESCE(st."isResolvedState", FALSE) = FALSE
                  )::bigint AS "unacknowledgedCount"
           FROM "AlertEpisodeMember" AS m
           INNER JOIN "Alert" AS a
             ON a."_id" = m."alertId" AND a."deletedAt" IS NULL
           LEFT JOIN "AlertState" AS st
             ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           WHERE m."deletedAt" IS NULL
             AND m."alertEpisodeId" = ANY($1::uuid[])
           GROUP BY m."alertEpisodeId""#,
    )
    .bind(episode_ids)
    .fetch_all(pool)
    .await
    .map_err(failed)?;

    let mut out = HashMap::with_capacity(rows.len());
    for row in rows {
        let ep_id: Uuid = row.try_get("episodeId").map_err(failed)?;
        out.insert(
            ep_id,
            EpisodeMemberCounts {
                member_count: row.try_get("memberCount").unwrap_or(0),
                unresolved_count: row.try_get("unresolvedCount").unwrap_or(0),
                unacknowledged_count: row.try_get("unacknowledgedCount").unwrap_or(0),
            },
        );
    }
    Ok(out)
}

async fn fetch_incident_episode_member_counts(
    pool: &sqlx::PgPool,
    episode_ids: &[Uuid],
) -> Result<HashMap<Uuid, EpisodeMemberCounts>, HandlerError> {
    if episode_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT m."incidentEpisodeId" AS "episodeId",
                  COUNT(*)::bigint AS "memberCount",
                  COUNT(*) FILTER (WHERE COALESCE(st."isResolvedState", FALSE) = FALSE)::bigint AS "unresolvedCount",
                  COUNT(*) FILTER (
                      WHERE COALESCE(st."isAcknowledgedState", FALSE) = FALSE
                        AND COALESCE(st."isResolvedState", FALSE) = FALSE
                  )::bigint AS "unacknowledgedCount"
           FROM "IncidentEpisodeMember" AS m
           INNER JOIN "Incident" AS i
             ON i."_id" = m."incidentId" AND i."deletedAt" IS NULL
           LEFT JOIN "IncidentState" AS st
             ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           WHERE m."deletedAt" IS NULL
             AND m."incidentEpisodeId" = ANY($1::uuid[])
           GROUP BY m."incidentEpisodeId""#,
    )
    .bind(episode_ids)
    .fetch_all(pool)
    .await
    .map_err(failed)?;

    let mut out = HashMap::with_capacity(rows.len());
    for row in rows {
        let ep_id: Uuid = row.try_get("episodeId").map_err(failed)?;
        out.insert(
            ep_id,
            EpisodeMemberCounts {
                member_count: row.try_get("memberCount").unwrap_or(0),
                unresolved_count: row.try_get("unresolvedCount").unwrap_or(0),
                unacknowledged_count: row.try_get("unacknowledgedCount").unwrap_or(0),
            },
        );
    }
    Ok(out)
}

/// Evaluates open `AlertEpisode` rows via keyset pagination:
/// - never resolves empty episodes (`memberCount == 0`);
/// - stamps or clears `allAlertsResolvedAt` from live member state counts;
/// - auto-acknowledges when every member alert is acknowledged (#13511);
/// - honors resolve delay + flapping cooldown (`max(baseDelay, flappingCooldownMinutes)`);
/// - double-checks member counts under a per-episode lock before resolving.
async fn auto_resolve_alert_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut after_id: Option<Uuid> = None;
    let mut resolved = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT ep."_id", ep."projectId", ep."allAlertsResolvedAt",
                      COALESCE(ep."isFlapping", FALSE) AS "isFlapping",
                      COALESCE(st."isAcknowledgedState", FALSE) AS "isAcknowledged",
                      COALESCE(rule."enableResolveDelay", FALSE) AS "enableResolveDelay",
                      COALESCE(rule."resolveDelayMinutes", 0) AS "resolveDelayMinutes",
                      COALESCE(rule."enableFlappingDetection", FALSE) AS "enableFlappingDetection",
                      COALESCE(rule."flappingCooldownMinutes", 0) AS "flappingCooldownMinutes"
               FROM "AlertEpisode" AS ep
               INNER JOIN "AlertState" AS st
                 ON st."_id" = ep."currentAlertStateId" AND st."deletedAt" IS NULL
               LEFT JOIN "AlertGroupingRule" AS rule
                 ON rule."_id" = ep."alertGroupingRuleId" AND rule."deletedAt" IS NULL
               WHERE ep."deletedAt" IS NULL
                 AND st."isResolvedState" = FALSE
                 AND ($1::uuid IS NULL OR ep."_id" > $1)
               ORDER BY ep."_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(EPISODE_PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        let mut episode_ids = Vec::with_capacity(rows.len());
        for row in &rows {
            let id: Uuid = row.try_get("_id").map_err(failed)?;
            episode_ids.push(id);
            after_id = Some(id);
        }
        let counts_by_ep = fetch_alert_episode_member_counts(&deps.pool, &episode_ids).await?;
        let mut clear_all_resolved_ids: Vec<Uuid> = Vec::new();
        let mut stamp_all_resolved_ids: Vec<Uuid> = Vec::new();

        for row in &rows {
            if deadline.has_passed() {
                break;
            }
            let episode_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let all_resolved_at: Option<DateTime<Utc>> =
                row.try_get("allAlertsResolvedAt").ok().flatten();
            let is_flapping: bool = row.try_get("isFlapping").unwrap_or(false);
            let is_acknowledged: bool = row.try_get("isAcknowledged").unwrap_or(false);
            let enable_resolve_delay: bool = row.try_get("enableResolveDelay").unwrap_or(false);
            let resolve_delay_mins: i32 = row.try_get("resolveDelayMinutes").unwrap_or(0);
            let enable_flapping: bool = row.try_get("enableFlappingDetection").unwrap_or(false);
            let flapping_cooldown_mins: i32 = row.try_get("flappingCooldownMinutes").unwrap_or(0);

            let counts = counts_by_ep.get(&episode_id).copied().unwrap_or_default();

            // Never auto-resolve an empty episode.
            if counts.member_count == 0 {
                if all_resolved_at.is_some() {
                    clear_all_resolved_ids.push(episode_id);
                }
                continue;
            }

            if counts.unresolved_count > 0 {
                if all_resolved_at.is_some() {
                    clear_all_resolved_ids.push(episode_id);
                }
                // Auto-acknowledge when every active member alert is acknowledged (#13511).
                if counts.unacknowledged_count == 0 && !is_acknowledged {
                    acknowledge_alert_episode(&deps.pool, project_id, episode_id, now).await?;
                }
                continue;
            }

            let resolved_since = match all_resolved_at {
                Some(ts) => ts,
                None => {
                    stamp_all_resolved_ids.push(episode_id);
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
                continue;
            }

            let lock_key = format!("AlertEpisode:membership:{episode_id}");
            let lock_acquired = match deps.valkey.as_ref() {
                Some(valkey) => valkey
                    .set_if_absent(&lock_key, "1".to_string(), EPISODE_LOCK_TTL)
                    .await
                    .unwrap_or(true),
                None => true,
            };
            if !lock_acquired {
                continue;
            }

            let recheck = fetch_alert_episode_member_counts(&deps.pool, &[episode_id]).await?;
            let still_ready = recheck
                .get(&episode_id)
                .is_some_and(|c| c.member_count > 0 && c.unresolved_count == 0);
            if still_ready
                && transition_alert_episode_to_resolved(&deps.pool, project_id, episode_id, now)
                    .await?
            {
                resolved = resolved.saturating_add(1);
            }
            if let Some(valkey) = deps.valkey.as_ref() {
                let _ = valkey.delete(&lock_key).await;
            }
        }

        if !clear_all_resolved_ids.is_empty() {
            sqlx::query(
                r#"UPDATE "AlertEpisode"
                   SET "allAlertsResolvedAt" = NULL, "updatedAt" = $2, "version" = "version" + 1
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(&clear_all_resolved_ids)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }
        if !stamp_all_resolved_ids.is_empty() {
            sqlx::query(
                r#"UPDATE "AlertEpisode"
                   SET "allAlertsResolvedAt" = $2, "updatedAt" = $2, "version" = "version" + 1
                   WHERE "_id" = ANY($1::uuid[])
                     AND "deletedAt" IS NULL
                     AND "allAlertsResolvedAt" IS NULL"#,
            )
            .bind(&stamp_all_resolved_ids)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }

        if i64::try_from(rows.len()).unwrap_or(0) < EPISODE_PAGE_SIZE {
            break;
        }
    }

    Ok(resolved)
}

/// Resolves open `AlertEpisode` rows exceeding their grouping rule's inactivity timeout
/// and cascades resolution to open member alerts.
async fn resolve_inactive_alert_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut after_id: Option<Uuid> = None;
    let mut resolved = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT ep."_id", ep."projectId"
               FROM "AlertEpisode" AS ep
               INNER JOIN "AlertState" AS st
                 ON st."_id" = ep."currentAlertStateId" AND st."deletedAt" IS NULL
               INNER JOIN "AlertGroupingRule" AS rule
                 ON rule."_id" = ep."alertGroupingRuleId" AND rule."deletedAt" IS NULL
               WHERE ep."deletedAt" IS NULL
                 AND st."isResolvedState" = FALSE
                 AND rule."enableInactivityTimeout" = TRUE
                 AND rule."inactivityTimeoutMinutes" IS NOT NULL
                 AND rule."inactivityTimeoutMinutes" > 0
                 AND COALESCE(ep."lastAlertAddedAt", ep."createdAt")
                     + make_interval(mins => rule."inactivityTimeoutMinutes"::int) <= $1
                 AND ($2::uuid IS NULL OR ep."_id" > $2)
               ORDER BY ep."_id" ASC
               LIMIT $3"#,
        )
        .bind(now)
        .bind(after_id)
        .bind(EPISODE_PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let episode_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(episode_id);
            if deadline.has_passed() {
                break;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            if transition_alert_episode_to_resolved(&deps.pool, project_id, episode_id, now).await?
            {
                cascade_resolve_alert_episode_members(&deps.pool, project_id, episode_id, now)
                    .await?;
                resolved = resolved.saturating_add(1);
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < EPISODE_PAGE_SIZE {
            break;
        }
    }

    Ok(resolved)
}

async fn acknowledge_alert_episode(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    episode_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let ack_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "AlertState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isAcknowledgedState" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;

    let Some(state_id) = ack_state else {
        return Ok(false);
    };
    let res = sqlx::query(
        r#"UPDATE "AlertEpisode"
           SET "currentAlertStateId" = $2,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(episode_id)
    .bind(state_id)
    .bind(now)
    .execute(pool)
    .await
    .map_err(failed)?;

    if res.rows_affected() > 0 {
        sqlx::query(
            r#"INSERT INTO "AlertEpisodeStateTimeline"
               ("_id", "version", "projectId", "alertEpisodeId", "alertStateId", "startsAt", "isOwnerNotified")
               VALUES ($1, 1, $2, $3, $4, $5, FALSE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(episode_id)
        .bind(state_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(failed)?;
        return Ok(true);
    }
    Ok(false)
}

async fn transition_alert_episode_to_resolved(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    episode_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let resolved_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "AlertState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;

    let Some(state_id) = resolved_state else {
        return Ok(false);
    };

    let res = sqlx::query(
        r#"UPDATE "AlertEpisode"
           SET "currentAlertStateId" = $2,
               "resolvedAt" = $3,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(episode_id)
    .bind(state_id)
    .bind(now)
    .execute(pool)
    .await
    .map_err(failed)?;

    if res.rows_affected() > 0 {
        sqlx::query(
            r#"INSERT INTO "AlertEpisodeStateTimeline"
               ("_id", "version", "projectId", "alertEpisodeId", "alertStateId", "startsAt", "isOwnerNotified")
               VALUES ($1, 1, $2, $3, $4, $5, FALSE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(episode_id)
        .bind(state_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(failed)?;
        return Ok(true);
    }
    Ok(false)
}

async fn cascade_resolve_alert_episode_members(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    episode_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), HandlerError> {
    let resolved_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "AlertState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(state_id) = resolved_state else {
        return Ok(());
    };

    let open_alert_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT a."_id"
           FROM "AlertEpisodeMember" AS m
           INNER JOIN "Alert" AS a
             ON a."_id" = m."alertId" AND a."deletedAt" IS NULL
           INNER JOIN "AlertState" AS st
             ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           WHERE m."deletedAt" IS NULL
             AND m."alertEpisodeId" = $1
             AND st."isResolvedState" = FALSE"#,
    )
    .bind(episode_id)
    .fetch_all(pool)
    .await
    .map_err(failed)?;

    if open_alert_ids.is_empty() {
        return Ok(());
    }
    let updated_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "Alert"
           SET "currentAlertStateId" = $2,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL
           RETURNING "_id""#,
    )
    .bind(&open_alert_ids)
    .bind(state_id)
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    if !updated_ids.is_empty() {
        let timeline_ids: Vec<Uuid> = (0..updated_ids.len()).map(|_| Uuid::new_v4()).collect();
        sqlx::query(
            r#"INSERT INTO "AlertStateTimeline"
               ("_id", "version", "projectId", "alertId", "alertStateId", "startsAt", "isOwnerNotified")
               SELECT t.tl_id, 1, $3, t.alert_id, $4, $5, FALSE
               FROM UNNEST($1::uuid[], $2::uuid[]) AS t(tl_id, alert_id)"#,
        )
        .bind(&timeline_ids)
        .bind(&updated_ids)
        .bind(project_id)
        .bind(state_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    Ok(())
}

/// Evaluates open `IncidentEpisode` rows via keyset pagination:
/// - never resolves empty episodes (`memberCount == 0`);
/// - stamps or clears `allIncidentsResolvedAt` from live member state counts;
/// - auto-acknowledges when every member incident is acknowledged (#13511);
/// - honors resolve delay and double-checks member counts under lock before resolving.
async fn auto_resolve_incident_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut after_id: Option<Uuid> = None;
    let mut resolved = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT ep."_id", ep."projectId", ep."allIncidentsResolvedAt",
                      COALESCE(st."isAcknowledgedState", FALSE) AS "isAcknowledged",
                      COALESCE(rule."enableResolveDelay", FALSE) AS "enableResolveDelay",
                      COALESCE(rule."resolveDelayMinutes", 0) AS "resolveDelayMinutes"
               FROM "IncidentEpisode" AS ep
               INNER JOIN "IncidentState" AS st
                 ON st."_id" = ep."currentIncidentStateId" AND st."deletedAt" IS NULL
               LEFT JOIN "IncidentGroupingRule" AS rule
                 ON rule."_id" = ep."incidentGroupingRuleId" AND rule."deletedAt" IS NULL
               WHERE ep."deletedAt" IS NULL
                 AND st."isResolvedState" = FALSE
                 AND ($1::uuid IS NULL OR ep."_id" > $1)
               ORDER BY ep."_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(EPISODE_PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        let mut episode_ids = Vec::with_capacity(rows.len());
        for row in &rows {
            let id: Uuid = row.try_get("_id").map_err(failed)?;
            episode_ids.push(id);
            after_id = Some(id);
        }
        let counts_by_ep = fetch_incident_episode_member_counts(&deps.pool, &episode_ids).await?;
        let mut clear_all_resolved_ids: Vec<Uuid> = Vec::new();
        let mut stamp_all_resolved_ids: Vec<Uuid> = Vec::new();

        for row in &rows {
            if deadline.has_passed() {
                break;
            }
            let episode_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let all_resolved_at: Option<DateTime<Utc>> =
                row.try_get("allIncidentsResolvedAt").ok().flatten();
            let is_acknowledged: bool = row.try_get("isAcknowledged").unwrap_or(false);
            let enable_resolve_delay: bool = row.try_get("enableResolveDelay").unwrap_or(false);
            let resolve_delay_mins: i32 = row.try_get("resolveDelayMinutes").unwrap_or(0);

            let counts = counts_by_ep.get(&episode_id).copied().unwrap_or_default();

            if counts.member_count == 0 {
                if all_resolved_at.is_some() {
                    clear_all_resolved_ids.push(episode_id);
                }
                continue;
            }

            if counts.unresolved_count > 0 {
                if all_resolved_at.is_some() {
                    clear_all_resolved_ids.push(episode_id);
                }
                if counts.unacknowledged_count == 0 && !is_acknowledged {
                    acknowledge_incident_episode(&deps.pool, project_id, episode_id, now).await?;
                }
                continue;
            }

            let resolved_since = match all_resolved_at {
                Some(ts) => ts,
                None => {
                    stamp_all_resolved_ids.push(episode_id);
                    now
                }
            };

            let delay_mins = if enable_resolve_delay {
                i64::from(resolve_delay_mins.max(0))
            } else {
                0
            };
            if now < resolved_since + ChronoDuration::minutes(delay_mins) {
                continue;
            }

            let lock_key = format!("IncidentEpisode:membership:{episode_id}");
            let lock_acquired = match deps.valkey.as_ref() {
                Some(valkey) => valkey
                    .set_if_absent(&lock_key, "1".to_string(), EPISODE_LOCK_TTL)
                    .await
                    .unwrap_or(true),
                None => true,
            };
            if !lock_acquired {
                continue;
            }

            let recheck = fetch_incident_episode_member_counts(&deps.pool, &[episode_id]).await?;
            let still_ready = recheck
                .get(&episode_id)
                .is_some_and(|c| c.member_count > 0 && c.unresolved_count == 0);
            if still_ready
                && transition_incident_episode_to_resolved(&deps.pool, project_id, episode_id, now)
                    .await?
            {
                resolved = resolved.saturating_add(1);
            }
            if let Some(valkey) = deps.valkey.as_ref() {
                let _ = valkey.delete(&lock_key).await;
            }
        }

        if !clear_all_resolved_ids.is_empty() {
            sqlx::query(
                r#"UPDATE "IncidentEpisode"
                   SET "allIncidentsResolvedAt" = NULL, "updatedAt" = $2, "version" = "version" + 1
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(&clear_all_resolved_ids)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }
        if !stamp_all_resolved_ids.is_empty() {
            sqlx::query(
                r#"UPDATE "IncidentEpisode"
                   SET "allIncidentsResolvedAt" = $2, "updatedAt" = $2, "version" = "version" + 1
                   WHERE "_id" = ANY($1::uuid[])
                     AND "deletedAt" IS NULL
                     AND "allIncidentsResolvedAt" IS NULL"#,
            )
            .bind(&stamp_all_resolved_ids)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }

        if i64::try_from(rows.len()).unwrap_or(0) < EPISODE_PAGE_SIZE {
            break;
        }
    }

    Ok(resolved)
}

/// Resolves open `IncidentEpisode` rows exceeding their grouping rule's inactivity timeout
/// and cascades resolution to open member incidents.
async fn resolve_inactive_incident_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut after_id: Option<Uuid> = None;
    let mut resolved = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT ep."_id", ep."projectId"
               FROM "IncidentEpisode" AS ep
               INNER JOIN "IncidentState" AS st
                 ON st."_id" = ep."currentIncidentStateId" AND st."deletedAt" IS NULL
               INNER JOIN "IncidentGroupingRule" AS rule
                 ON rule."_id" = ep."incidentGroupingRuleId" AND rule."deletedAt" IS NULL
               WHERE ep."deletedAt" IS NULL
                 AND st."isResolvedState" = FALSE
                 AND rule."enableInactivityTimeout" = TRUE
                 AND rule."inactivityTimeoutMinutes" IS NOT NULL
                 AND rule."inactivityTimeoutMinutes" > 0
                 AND COALESCE(ep."lastIncidentAddedAt", ep."createdAt")
                     + make_interval(mins => rule."inactivityTimeoutMinutes"::int) <= $1
                 AND ($2::uuid IS NULL OR ep."_id" > $2)
               ORDER BY ep."_id" ASC
               LIMIT $3"#,
        )
        .bind(now)
        .bind(after_id)
        .bind(EPISODE_PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let episode_id: Uuid = row.try_get("_id").map_err(failed)?;
            after_id = Some(episode_id);
            if deadline.has_passed() {
                break;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            if transition_incident_episode_to_resolved(&deps.pool, project_id, episode_id, now)
                .await?
            {
                cascade_resolve_incident_episode_members(&deps.pool, project_id, episode_id, now)
                    .await?;
                resolved = resolved.saturating_add(1);
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < EPISODE_PAGE_SIZE {
            break;
        }
    }

    Ok(resolved)
}

async fn acknowledge_incident_episode(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    episode_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let ack_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isAcknowledgedState" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;

    let Some(state_id) = ack_state else {
        return Ok(false);
    };
    let res = sqlx::query(
        r#"UPDATE "IncidentEpisode"
           SET "currentIncidentStateId" = $2,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(episode_id)
    .bind(state_id)
    .bind(now)
    .execute(pool)
    .await
    .map_err(failed)?;

    if res.rows_affected() > 0 {
        sqlx::query(
            r#"INSERT INTO "IncidentEpisodeStateTimeline"
               ("_id", "version", "projectId", "incidentEpisodeId", "incidentStateId",
                "startsAt", "isOwnerNotified", "shouldStatusPageSubscribersBeNotified",
                "subscriberNotificationStatus")
               VALUES ($1, 1, $2, $3, $4, $5, FALSE, FALSE, 'Skipped')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(episode_id)
        .bind(state_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(failed)?;
        return Ok(true);
    }
    Ok(false)
}

async fn transition_incident_episode_to_resolved(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    episode_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let resolved_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;

    let Some(state_id) = resolved_state else {
        return Ok(false);
    };

    let res = sqlx::query(
        r#"UPDATE "IncidentEpisode"
           SET "currentIncidentStateId" = $2,
               "resolvedAt" = $3,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(episode_id)
    .bind(state_id)
    .bind(now)
    .execute(pool)
    .await
    .map_err(failed)?;

    if res.rows_affected() > 0 {
        sqlx::query(
            r#"INSERT INTO "IncidentEpisodeStateTimeline"
               ("_id", "version", "projectId", "incidentEpisodeId", "incidentStateId",
                "startsAt", "isOwnerNotified", "shouldStatusPageSubscribersBeNotified",
                "subscriberNotificationStatus")
               VALUES ($1, 1, $2, $3, $4, $5, FALSE, FALSE, 'Skipped')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(episode_id)
        .bind(state_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(failed)?;
        return Ok(true);
    }
    Ok(false)
}

async fn cascade_resolve_incident_episode_members(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    episode_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), HandlerError> {
    let resolved_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentState"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isResolvedState" = TRUE
           ORDER BY "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(state_id) = resolved_state else {
        return Ok(());
    };

    let open_incident_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT i."_id"
           FROM "IncidentEpisodeMember" AS m
           INNER JOIN "Incident" AS i
             ON i."_id" = m."incidentId" AND i."deletedAt" IS NULL
           INNER JOIN "IncidentState" AS st
             ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           WHERE m."deletedAt" IS NULL
             AND m."incidentEpisodeId" = $1
             AND st."isResolvedState" = FALSE"#,
    )
    .bind(episode_id)
    .fetch_all(pool)
    .await
    .map_err(failed)?;

    if open_incident_ids.is_empty() {
        return Ok(());
    }
    let updated_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "Incident"
           SET "currentIncidentStateId" = $2,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL
           RETURNING "_id""#,
    )
    .bind(&open_incident_ids)
    .bind(state_id)
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    if !updated_ids.is_empty() {
        let timeline_ids: Vec<Uuid> = (0..updated_ids.len()).map(|_| Uuid::new_v4()).collect();
        sqlx::query(
            r#"INSERT INTO "IncidentStateTimeline"
               ("_id", "version", "projectId", "incidentId", "incidentStateId",
                "startsAt", "isOwnerNotified", "shouldStatusPageSubscribersBeNotified",
                "subscriberNotificationStatus")
               SELECT t.tl_id, 1, $3, t.incident_id, $4, $5, FALSE, FALSE, 'Skipped'
               FROM UNNEST($1::uuid[], $2::uuid[]) AS t(tl_id, incident_id)"#,
        )
        .bind(&timeline_ids)
        .bind(&updated_ids)
        .bind(project_id)
        .bind(state_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    Ok(())
}

/// Evaluates alerts whose alert-to-incident rule wait expired (`nextIncidentRuleCheckAt <= NOW()`).
async fn declare_incidents_when_wait_is_up(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let alerts = sqlx::query(
        r#"SELECT a."_id", a."projectId", a."title", a."description"
           FROM "Alert" AS a
           INNER JOIN "AlertState" AS st
             ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           WHERE a."deletedAt" IS NULL
             AND st."isResolvedState" = FALSE
             AND a."nextIncidentRuleCheckAt" IS NOT NULL
             AND a."nextIncidentRuleCheckAt" <= $1
           ORDER BY a."nextIncidentRuleCheckAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut processed = 0u64;
    for alert in alerts {
        if deadline.has_passed() {
            break;
        }
        let alert_id: Uuid = alert.try_get("_id").map_err(failed)?;
        let project_id: Uuid = alert.try_get("projectId").map_err(failed)?;
        let title: String = alert.try_get("title").map_err(failed)?;
        let description: Option<String> = alert.try_get("description").map_err(failed)?;

        // Find first enabled matching AlertIncidentRule for this project.
        let rule = sqlx::query(
            r#"SELECT "_id", "incidentSeverityId", "showIncidentOnStatusPage"
               FROM "AlertIncidentRule"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
               ORDER BY "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;

        if let Some(rule) = rule {
            let rule_id: Uuid = rule.try_get("_id").map_err(failed)?;
            let severity_id: Option<Uuid> = rule.try_get("incidentSeverityId").map_err(failed)?;
            let show_on_status: bool = rule
                .try_get::<Option<bool>, _>("showIncidentOnStatusPage")
                .map_err(failed)?
                .unwrap_or(true);
            let created_state: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id"
                   FROM "IncidentState"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND "isCreatedState" = TRUE
                   ORDER BY "order" ASC, "createdAt" ASC
                   LIMIT 1"#,
            )
            .bind(project_id)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?;

            let target_severity = match severity_id {
                Some(s) => Some(s),
                None => sqlx::query_scalar(
                    r#"SELECT "_id"
                       FROM "IncidentSeverity"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL
                       ORDER BY "order" ASC, "createdAt" ASC
                       LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&deps.pool)
                .await
                .map_err(failed)?,
            };

            if let (Some(state_id), Some(sev_id)) = (created_state, target_severity) {
                let incident_id = Uuid::new_v4();
                let slug = format!("incident-{}", incident_id.simple());
                sqlx::query(
                    r#"INSERT INTO "Incident"
                       ("_id", "version", "projectId", "title", "description", "slug",
                        "currentIncidentStateId", "incidentSeverityId",
                        "isVisibleOnStatusPage", "isCreatedAutomatically",
                        "declaredAt", "alertIncidentRuleId")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, TRUE, $9, $10)"#,
                )
                .bind(incident_id)
                .bind(project_id)
                .bind(title)
                .bind(description.unwrap_or_default())
                .bind(slug)
                .bind(state_id)
                .bind(sev_id)
                .bind(show_on_status)
                .bind(now)
                .bind(rule_id)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            }
        }

        let cleared = sqlx::query(
            r#"UPDATE "Alert"
               SET "nextIncidentRuleCheckAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        processed = processed.saturating_add(cleared.rows_affected());
    }
    Ok(processed)
}

/// Checks active `IncidentSla` rows for at-risk transitions and response or
/// resolution deadline breaches, updating `"IncidentSla"."status"` to Node's
/// exact spaced values (`'At Risk'`, `'Response Breached'`, `'Resolution Breached'`)
/// and notifying incident/project owners via [`crate::user_notifications::UserNotificationService`].
async fn check_sla_breaches(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let notif_service =
        crate::user_notifications::UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();

    let mut after_id: Option<Uuid> = None;
    let mut processed = 0u64;

    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT s."_id", s."projectId", s."incidentId", s."status",
                      s."slaStartedAt", s."responseDeadline", s."resolutionDeadline",
                      s."respondedAt", s."breachNotificationSentAt",
                      COALESCE(NULLIF(r."atRiskThresholdInPercentage", 0), 80) AS "atRiskPct",
                      i."title" AS "incidentTitle",
                      i."incidentNumber",
                      i."incidentNumberWithPrefix"
               FROM "IncidentSla" s
               LEFT JOIN "IncidentSlaRule" r
                 ON r."_id" = s."incidentSlaRuleId" AND r."deletedAt" IS NULL
               LEFT JOIN "Incident" i
                 ON i."_id" = s."incidentId" AND i."deletedAt" IS NULL
               WHERE s."deletedAt" IS NULL
                 AND s."resolvedAt" IS NULL
                 AND s."status" IN ('On Track', 'At Risk')
                 AND ($1::uuid IS NULL OR s."_id" > $1)
               ORDER BY s."_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(BATCH_LIMIT)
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
            let current_status: String = row.try_get("status").map_err(failed)?;
            let started_at: Option<chrono::DateTime<Utc>> =
                row.try_get("slaStartedAt").ok().flatten();
            let response_deadline: Option<chrono::DateTime<Utc>> =
                row.try_get("responseDeadline").ok().flatten();
            let resolution_deadline: Option<chrono::DateTime<Utc>> =
                row.try_get("resolutionDeadline").ok().flatten();
            let responded_at: Option<chrono::DateTime<Utc>> =
                row.try_get("respondedAt").ok().flatten();
            let breach_notified_at: Option<chrono::DateTime<Utc>> =
                row.try_get("breachNotificationSentAt").ok().flatten();
            let at_risk_pct: i32 = row.try_get("atRiskPct").unwrap_or(80);
            let incident_title: String = row
                .try_get::<Option<String>, _>("incidentTitle")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Incident".to_string());
            let incident_number: Option<i32> = row.try_get("incidentNumber").ok().flatten();
            let incident_number_label: String = row
                .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    incident_number.map_or_else(|| "#".to_string(), |n| format!("#{n}"))
                });

            let (next_status, breach_kind, breached_deadline) = if let Some(res_dl) =
                resolution_deadline.filter(|dl| *dl < now)
            {
                ("Resolution Breached", Some("resolution"), Some(res_dl))
            } else if responded_at.is_none() && response_deadline.is_some_and(|dl| dl < now) {
                ("Response Breached", Some("response"), response_deadline)
            } else if current_status == "On Track" {
                let threshold = f64::from(at_risk_pct.clamp(1, 100)) / 100.0;
                let exceeds = |dl: Option<DateTime<Utc>>| -> bool {
                    match (started_at, dl) {
                        (Some(start), Some(dl)) => {
                            let total_secs = (dl - start).num_seconds();
                            let elapsed_secs = (now - start).num_seconds();
                            total_secs > 0 && (elapsed_secs as f64 / total_secs as f64) >= threshold
                        }
                        _ => false,
                    }
                };
                let is_at_risk = (responded_at.is_none() && exceeds(response_deadline))
                    || exceeds(resolution_deadline);
                if is_at_risk {
                    ("At Risk", None, None)
                } else {
                    continue;
                }
            } else {
                continue;
            };

            let is_breach = breach_kind.is_some();
            let updated = sqlx::query(
                r#"UPDATE "IncidentSla"
                   SET "status" = $2,
                       "breachNotificationSentAt" = CASE WHEN $3 THEN COALESCE("breachNotificationSentAt", $4) ELSE "breachNotificationSentAt" END,
                       "updatedAt" = $4,
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "status" = $5
                     AND "deletedAt" IS NULL"#,
            )
            .bind(sla_id)
            .bind(next_status)
            .bind(is_breach)
            .bind(now)
            .bind(&current_status)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;

            if updated.rows_affected() == 0 {
                continue;
            }
            processed = processed.saturating_add(1);

            if is_breach && breach_notified_at.is_none() {
                let kind_label = breach_kind.unwrap_or("response");
                let owner_ids =
                    resolve_incident_or_project_owner_ids(&deps.pool, project_id, incident_id)
                        .await;
                let incident_url =
                    format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
                let deadline_str = breached_deadline
                    .map(|dt| dt.to_rfc3339())
                    .unwrap_or_else(|| now.to_rfc3339());
                let subject =
                    format!("SLA breached: Incident {incident_number_label} ({incident_title})");
                let sms_msg = format!(
                    "OneUptime: Incident {incident_number_label} ({incident_title}) missed its SLA {kind_label} deadline. Turn off in User Settings > Notification Settings."
                );
                let call_msg = format!(
                    "This is a notification from OneUptime. Incident {incident_number_label}, {incident_title}, has missed its SLA {kind_label} deadline. You can turn off these notifications in User Settings under Notification Settings."
                );
                let push_title = format!("SLA breached: Incident {incident_number_label}");
                let push_body = format!("{incident_title} - missed its SLA {kind_label} deadline.");

                for uid in owner_ids {
                    if let Err(err) = crate::user_notifications::UserNotificationService::ensure_incident_sla_breached_setting(
                        &deps.pool,
                        project_id,
                        uid,
                    )
                    .await
                    {
                        tracing::warn!(
                            %project_id,
                            user_id = %uid,
                            error = %err,
                            "Failed to ensure incident SLA breached notification setting"
                        );
                    }
                    let mut vars = serde_json::Map::new();
                    vars.insert(
                        "incidentTitle".to_string(),
                        serde_json::Value::String(incident_title.clone()),
                    );
                    vars.insert(
                        "incidentNumber".to_string(),
                        serde_json::Value::String(incident_number_label.clone()),
                    );
                    vars.insert(
                        "breachType".to_string(),
                        serde_json::Value::String(kind_label.to_string()),
                    );
                    vars.insert(
                        "slaStatus".to_string(),
                        serde_json::Value::String(next_status.to_string()),
                    );
                    vars.insert(
                        "deadline".to_string(),
                        serde_json::Value::String(deadline_str.clone()),
                    );
                    vars.insert(
                        "incidentViewLink".to_string(),
                        serde_json::Value::String(incident_url.clone()),
                    );

                    let sla_wa = build_whatsapp_template_message(
                        WhatsAppTemplateId::IncidentReminderOwnerNotification,
                        [
                            (
                                "incident_number",
                                clean_whatsapp_record_number(&incident_number_label),
                            ),
                            ("incident_title", incident_title.clone()),
                            ("incident_state", next_status.to_string()),
                            (
                                "elapsed_time",
                                format!("past SLA {kind_label} deadline ({deadline_str})"),
                            ),
                            ("incident_link", incident_url.clone()),
                        ],
                    );
                    let req = crate::user_notifications::SendUserNotificationRequest {
                        project_id,
                        user_id: uid,
                        event_type: crate::user_notifications::EVENT_INCIDENT_SLA_BREACHED
                            .to_string(),
                        channels: crate::user_notifications::NotificationChannelsScope::All,
                        email_envelope: ou_notifications::email_templates::EmailEnvelope {
                            subject: subject.clone(),
                            is_subject_literal: true,
                            template_type: Some("IncidentOwnerSlaBreached.hbs".to_string()),
                            vars,
                            body: None,
                            language: None,
                        },
                        sms_message: sms_msg.clone(),
                        call_message: call_msg.clone(),
                        push_title: push_title.clone(),
                        push_body: push_body.clone(),
                        push_url: Some(incident_url.clone()),
                        whatsapp: Some(UserWhatsAppPayload {
                            template_key: sla_wa.template_key,
                            body_template: sla_wa.body_template,
                            var_order: sla_wa.ordered_param_names,
                            vars: sla_wa.variables,
                            preview_text: sla_wa.preview_text,
                        }),
                        telegram_html: None,
                        workspace_markdown: None,
                        about: crate::user_notifications::NotificationAbout {
                            project_id: Some(project_id),
                            user_id: Some(uid),
                            incident_id: Some(incident_id),
                            ..crate::user_notifications::NotificationAbout::default()
                        },
                    };
                    if let Err(err) = notif_service.send_user_notification(&req).await {
                        tracing::warn!(
                            incident_id = %incident_id,
                            user_id = %uid,
                            "Failed to send SLA breach notification: {err}"
                        );
                    }
                }
            }
        }

        if i64::try_from(rows.len()).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }

    Ok(processed)
}

async fn resolve_incident_or_project_owner_ids(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Vec<Uuid> {
    let explicit: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT DISTINCT uid FROM (
               SELECT "userId" AS uid
               FROM "IncidentOwnerUser"
               WHERE "projectId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL
               UNION
               SELECT tm."userId" AS uid
               FROM "IncidentOwnerTeam" iot
               JOIN "TeamMember" tm
                 ON tm."teamId" = iot."teamId"
                AND tm."projectId" = $1
                AND tm."hasAcceptedInvitation" = TRUE
                AND tm."deletedAt" IS NULL
               WHERE iot."projectId" = $1 AND iot."incidentId" = $2 AND iot."deletedAt" IS NULL
           ) AS owners
           WHERE uid IS NOT NULL"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(
                %project_id,
                %incident_id,
                error = %err,
                "Failed to load explicit incident owners"
            );
            Vec::new()
        }
    };

    if !explicit.is_empty() {
        return explicit;
    }

    match sqlx::query_scalar(
        r#"SELECT DISTINCT tm."userId"
           FROM "TeamMember" tm
           JOIN "TeamPermission" tp
             ON tp."teamId" = tm."teamId"
            AND tp."projectId" = $1
            AND tp."deletedAt" IS NULL
           WHERE tm."projectId" = $1
             AND tm."hasAcceptedInvitation" = TRUE
             AND tm."deletedAt" IS NULL
             AND tp."permission" = 'ProjectOwner'"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(
                %project_id,
                %incident_id,
                error = %err,
                "Failed to load fallback ProjectOwner recipients for incident"
            );
            Vec::new()
        }
    }
}

/// Escapes Markdown control characters in inline strings so untrusted incident
/// titles cannot break rendered SLA reminder notes.
fn escape_markdown_inline(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(
            ch,
            '\\' | '`'
                | '*'
                | '_'
                | '{'
                | '}'
                | '['
                | ']'
                | '('
                | ')'
                | '#'
                | '+'
                | '-'
                | '.'
                | '!'
                | '|'
                | '>'
                | '~'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn format_human_duration(secs: i64) -> String {
    let overdue = secs < 0;
    let abs_secs = secs.unsigned_abs();
    let days = abs_secs / 86_400;
    let hours = (abs_secs % 86_400) / 3_600;
    let mins = (abs_secs % 3_600) / 60;
    let body = if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{abs_secs}s")
    };
    if overdue {
        format!("overdue by {body}")
    } else {
        body
    }
}

struct SlaReminderTemplateContext<'a> {
    template: Option<&'a str>,
    default_template: &'a str,
    incident_title: &'a str,
    incident_number: &'a str,
    sla_status: &'a str,
    sla_started_at: DateTime<Utc>,
    response_deadline: Option<DateTime<Utc>>,
    resolution_deadline: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
}

fn render_sla_note_template(ctx: &SlaReminderTemplateContext<'_>) -> String {
    let raw = ctx
        .template
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ctx.default_template);
    let escaped_title = escape_markdown_inline(ctx.incident_title);
    let elapsed = format_human_duration((ctx.now - ctx.sla_started_at).num_seconds().max(0));
    let resp_str = ctx
        .response_deadline
        .map(|d| d.to_rfc3339())
        .unwrap_or_else(|| "N/A".to_string());
    let res_str = ctx
        .resolution_deadline
        .map(|d| d.to_rfc3339())
        .unwrap_or_else(|| "N/A".to_string());
    let time_to_resp = ctx
        .response_deadline
        .map(|d| format_human_duration((d - ctx.now).num_seconds()))
        .unwrap_or_else(|| "N/A".to_string());
    let time_to_res = ctx
        .resolution_deadline
        .map(|d| format_human_duration((d - ctx.now).num_seconds()))
        .unwrap_or_else(|| "N/A".to_string());

    raw.replace("{{incidentTitle}}", &escaped_title)
        .replace("{{incidentNumber}}", ctx.incident_number)
        .replace("{{elapsedTime}}", &elapsed)
        .replace("{{responseDeadline}}", &resp_str)
        .replace("{{resolutionDeadline}}", &res_str)
        .replace("{{slaStatus}}", ctx.sla_status)
        .replace("{{timeToResponseDeadline}}", &time_to_resp)
        .replace("{{timeToResolutionDeadline}}", &time_to_res)
}

/// Posts scheduled internal and public SLA reminder notes on active `IncidentSla`
/// records via keyset pagination (`IncidentSla:SendNoteReminders`).
///
/// Private incidents (`Incident.isPrivate = TRUE`) are skipped on the public
/// reminder pass without advancing `lastPublicNoteReminderSentAt`.
async fn send_sla_note_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut processed = 0u64;

    // 1. Internal note reminders pass (keyset paginated).
    let mut after_id: Option<Uuid> = None;
    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT sla."_id", sla."projectId", sla."incidentId", sla."status",
                      sla."slaStartedAt", sla."responseDeadline", sla."resolutionDeadline",
                      rule."internalNoteReminderTemplate" AS "template",
                      i."title" AS "incidentTitle",
                      i."incidentNumber",
                      i."incidentNumberWithPrefix"
               FROM "IncidentSla" AS sla
               INNER JOIN "IncidentSlaRule" AS rule
                 ON rule."_id" = sla."incidentSlaRuleId" AND rule."deletedAt" IS NULL
               INNER JOIN "Incident" AS i
                 ON i."_id" = sla."incidentId" AND i."deletedAt" IS NULL
               WHERE sla."deletedAt" IS NULL
                 AND sla."resolvedAt" IS NULL
                 AND rule."internalNoteReminderIntervalInMinutes" IS NOT NULL
                 AND rule."internalNoteReminderIntervalInMinutes" > 0
                 AND COALESCE(sla."lastInternalNoteReminderSentAt", sla."slaStartedAt", sla."createdAt")
                     + make_interval(mins => rule."internalNoteReminderIntervalInMinutes"::int) <= $1
                 AND ($2::uuid IS NULL OR sla."_id" > $2)
               ORDER BY sla."_id" ASC
               LIMIT $3"#,
        )
        .bind(now)
        .bind(after_id)
        .bind(BATCH_LIMIT)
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
            let status: String = row
                .try_get("status")
                .unwrap_or_else(|_| "On Track".to_string());
            let sla_started_at: DateTime<Utc> = row.try_get("slaStartedAt").unwrap_or(now);
            let response_deadline: Option<DateTime<Utc>> =
                row.try_get("responseDeadline").ok().flatten();
            let resolution_deadline: Option<DateTime<Utc>> =
                row.try_get("resolutionDeadline").ok().flatten();
            let template: Option<String> = row.try_get("template").ok().flatten();
            let incident_title: String = row
                .try_get::<Option<String>, _>("incidentTitle")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Incident".to_string());
            let incident_number: Option<i32> = row.try_get("incidentNumber").ok().flatten();
            let number_label: String = row
                .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    incident_number.map_or_else(|| "#".to_string(), |n| format!("#{n}"))
                });

            let note = render_sla_note_template(&SlaReminderTemplateContext {
                template: template.as_deref(),
                default_template: "**SLA Internal Note Reminder**: Incident {{incidentNumber}} ({{incidentTitle}}) is still open. Status: {{slaStatus}}. Elapsed time: {{elapsedTime}}.",
                incident_title: &incident_title,
                incident_number: &number_label,
                sla_status: &status,
                sla_started_at,
                response_deadline,
                resolution_deadline,
                now,
            });

            sqlx::query(
                r#"INSERT INTO "IncidentInternalNote"
                   ("_id", "version", "projectId", "incidentId", "note",
                    "isOwnerNotified", "postedAt", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, TRUE, $5, 'System', $5, $5)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(incident_id)
            .bind(&note)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;

            let updated = sqlx::query(
                r#"UPDATE "IncidentSla"
                   SET "lastInternalNoteReminderSentAt" = $2,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(sla_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            processed = processed.saturating_add(updated.rows_affected());
        }

        if i64::try_from(rows.len()).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }

    // 2. Public note reminders pass (keyset paginated; skips private incidents).
    after_id = None;
    loop {
        if deadline.has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT sla."_id", sla."projectId", sla."incidentId", sla."status",
                      sla."slaStartedAt", sla."responseDeadline", sla."resolutionDeadline",
                      rule."publicNoteReminderTemplate" AS "template",
                      i."title" AS "incidentTitle",
                      i."incidentNumber",
                      i."incidentNumberWithPrefix",
                      COALESCE(i."isPrivate", FALSE) AS "isPrivate"
               FROM "IncidentSla" AS sla
               INNER JOIN "IncidentSlaRule" AS rule
                 ON rule."_id" = sla."incidentSlaRuleId" AND rule."deletedAt" IS NULL
               INNER JOIN "Incident" AS i
                 ON i."_id" = sla."incidentId" AND i."deletedAt" IS NULL
               WHERE sla."deletedAt" IS NULL
                 AND sla."resolvedAt" IS NULL
                 AND rule."publicNoteReminderIntervalInMinutes" IS NOT NULL
                 AND rule."publicNoteReminderIntervalInMinutes" > 0
                 AND COALESCE(sla."lastPublicNoteReminderSentAt", sla."slaStartedAt", sla."createdAt")
                     + make_interval(mins => rule."publicNoteReminderIntervalInMinutes"::int) <= $1
                 AND ($2::uuid IS NULL OR sla."_id" > $2)
               ORDER BY sla."_id" ASC
               LIMIT $3"#,
        )
        .bind(now)
        .bind(after_id)
        .bind(BATCH_LIMIT)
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
            let is_private: bool = row.try_get("isPrivate").unwrap_or(false);
            if is_private {
                // Private incidents never receive public SLA reminder notes and do not advance the timestamp.
                continue;
            }
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
            let status: String = row
                .try_get("status")
                .unwrap_or_else(|_| "On Track".to_string());
            let sla_started_at: DateTime<Utc> = row.try_get("slaStartedAt").unwrap_or(now);
            let response_deadline: Option<DateTime<Utc>> =
                row.try_get("responseDeadline").ok().flatten();
            let resolution_deadline: Option<DateTime<Utc>> =
                row.try_get("resolutionDeadline").ok().flatten();
            let template: Option<String> = row.try_get("template").ok().flatten();
            let incident_title: String = row
                .try_get::<Option<String>, _>("incidentTitle")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Incident".to_string());
            let incident_number: Option<i32> = row.try_get("incidentNumber").ok().flatten();
            let number_label: String = row
                .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    incident_number.map_or_else(|| "#".to_string(), |n| format!("#{n}"))
                });

            let note = render_sla_note_template(&SlaReminderTemplateContext {
                template: template.as_deref(),
                default_template: "We are continuing to investigate incident {{incidentNumber}} ({{incidentTitle}}). Current status: {{slaStatus}}. Elapsed time: {{elapsedTime}}.",
                incident_title: &incident_title,
                incident_number: &number_label,
                sla_status: &status,
                sla_started_at,
                response_deadline,
                resolution_deadline,
                now,
            });

            sqlx::query(
                r#"INSERT INTO "IncidentPublicNote"
                   ("_id", "version", "projectId", "incidentId", "note",
                    "isOwnerNotified", "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                    "subscriberNotificationStatusOnNoteCreated", "isPublished",
                    "postedAt", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, TRUE, FALSE, 'Skipped', TRUE, $5, 'System', $5, $5)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(incident_id)
            .bind(&note)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;

            let updated = sqlx::query(
                r#"UPDATE "IncidentSla"
                   SET "lastPublicNoteReminderSentAt" = $2,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(sla_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            processed = processed.saturating_add(updated.rows_affected());
        }

        if i64::try_from(rows.len()).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }

    Ok(processed)
}

/// Bridges `ou-realtime`'s [`PostmortemMentionNotifier`] hook into `ou-workers`'s
/// [`UserNotificationService`] so idle postmortem sessions settled by workers
/// deliver real author-attributed mention notifications (#14085, #14118, #14089).
#[derive(Debug, Clone)]
pub struct WorkerPostmortemMentionNotifier {
    deps: ExecutorDeps,
}

impl WorkerPostmortemMentionNotifier {
    /// Creates a postmortem mention notifier backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl PostmortemMentionNotifier for WorkerPostmortemMentionNotifier {
    async fn notify(&self, dispatch: &PostmortemMentionDispatch) -> Result<(), String> {
        let Ok(project_id) = Uuid::parse_str(&dispatch.project_id) else {
            return Ok(());
        };
        let Ok(incident_id) = Uuid::parse_str(&dispatch.incident_id) else {
            return Ok(());
        };
        let author_id = dispatch
            .mentioned_by_user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let target_ids: Vec<Uuid> = dispatch
            .user_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();
        deliver_postmortem_mention_notifications(
            &self.deps,
            project_id,
            incident_id,
            author_id,
            &target_ids,
            &dispatch.context_text,
        )
        .await
        .map_err(|err| err.to_string())
    }
}

fn clip_excerpt(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let clipped: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{clipped}...")
    } else {
        clipped
    }
}

async fn filter_postmortem_mention_recipients(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    is_private: bool,
    candidates: &[Uuid],
    exclude_author: Option<Uuid>,
) -> Vec<Uuid> {
    let mut unique: Vec<Uuid> = Vec::new();
    let mut seen = HashSet::new();
    for &uid in candidates {
        if exclude_author == Some(uid) {
            continue;
        }
        if seen.insert(uid) {
            unique.push(uid);
        }
    }
    if unique.is_empty() {
        return Vec::new();
    }

    // Filter to accepted members of the project first.
    let accepted: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT DISTINCT "userId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "userId" = ANY($2::uuid[])
             AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&unique)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(
                %project_id,
                %incident_id,
                error = %err,
                "Failed to resolve accepted project members for postmortem mention recipients"
            );
            return Vec::new();
        }
    };

    if !is_private || accepted.is_empty() {
        return accepted;
    }

    // For private incidents, restrict to owners, incident members, owner teams, or ProjectOwner/ProjectAdmin.
    match sqlx::query_scalar(
        r#"SELECT DISTINCT uid FROM (
               SELECT "userId" AS uid FROM "IncidentOwnerUser"
                WHERE "projectId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL
               UNION
               SELECT "userId" AS uid FROM "IncidentMember"
                WHERE "projectId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL
               UNION
               SELECT tm."userId" AS uid
                 FROM "IncidentOwnerTeam" iot
                 JOIN "TeamMember" tm
                   ON tm."teamId" = iot."teamId"
                  AND tm."projectId" = $1
                  AND tm."hasAcceptedInvitation" = TRUE
                  AND tm."deletedAt" IS NULL
                WHERE iot."projectId" = $1 AND iot."incidentId" = $2 AND iot."deletedAt" IS NULL
               UNION
               SELECT tm."userId" AS uid
                 FROM "TeamMember" tm
                 JOIN "TeamPermission" tp
                   ON tp."teamId" = tm."teamId"
                  AND tp."projectId" = $1
                  AND tp."deletedAt" IS NULL
                  AND COALESCE(tp."isBlockPermission", FALSE) = FALSE
                WHERE tm."projectId" = $1
                  AND tm."hasAcceptedInvitation" = TRUE
                  AND tm."deletedAt" IS NULL
                  AND tp."permission" IN ('ProjectOwner', 'ProjectAdmin')
           ) AS allowed
           WHERE uid = ANY($3::uuid[])"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .bind(&accepted)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(
                %project_id,
                %incident_id,
                error = %err,
                "Failed to filter private incident postmortem mention recipients"
            );
            Vec::new()
        }
    }
}

async fn deliver_postmortem_mention_notifications(
    deps: &ExecutorDeps,
    project_id: Uuid,
    incident_id: Uuid,
    author_user_id: Option<Uuid>,
    mentioned_user_ids: &[Uuid],
    raw_excerpt: &str,
) -> Result<(), HandlerError> {
    if mentioned_user_ids.is_empty() {
        return Ok(());
    }

    let incident_row = sqlx::query(
        r#"SELECT "title", "incidentNumber", "incidentNumberWithPrefix",
                  COALESCE("isPrivate", FALSE) AS "isPrivate"
           FROM "Incident"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;

    let Some(inc) = incident_row else {
        return Ok(());
    };
    let is_private: bool = inc.try_get("isPrivate").unwrap_or(false);
    let recipients = filter_postmortem_mention_recipients(
        &deps.pool,
        project_id,
        incident_id,
        is_private,
        mentioned_user_ids,
        author_user_id,
    )
    .await;
    if recipients.is_empty() {
        return Ok(());
    }

    let title: String = inc
        .try_get::<Option<String>, _>("title")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Incident".to_string());
    let num: Option<i32> = inc.try_get("incidentNumber").ok().flatten();
    let num_prefix: Option<String> = inc
        .try_get::<Option<String>, _>("incidentNumberWithPrefix")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let incident_number_for_wa = num_prefix
        .as_deref()
        .map(clean_whatsapp_record_number)
        .unwrap_or_else(|| {
            num.map(|n| n.to_string())
                .unwrap_or_else(|| "0".to_string())
        });
    let incident_name = match num_prefix {
        Some(prefix) => format!("{prefix} ({title})"),
        None => match num {
            Some(n) => format!("#{n} ({title})"),
            None => title.clone(),
        },
    };

    let author_name = if let Some(uid) = author_user_id {
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(uid)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten();
        row.and_then(|(n, e)| {
            n.filter(|s| !s.trim().is_empty())
                .or_else(|| e.filter(|s| !s.trim().is_empty()))
        })
        .unwrap_or_else(|| "Someone".to_string())
    } else {
        "Someone".to_string()
    };

    let excerpt = clip_excerpt(raw_excerpt, POSTMORTEM_EXCERPT_MAX_CHARS);
    let base_url = deps.public_base_url();
    let postmortem_url =
        format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}/postmortem");
    let subject = format!("{author_name} mentioned you in the postmortem of {incident_name}");
    let body_msg = if excerpt.is_empty() {
        format!("{author_name} mentioned you in the postmortem of {incident_name}. View it at {postmortem_url}")
    } else {
        format!("{author_name} mentioned you in the postmortem of {incident_name}:\n\n\"{excerpt}\"\n\nView it at {postmortem_url}")
    };

    let notif_service = UserNotificationService::from_executor_deps(deps);
    for uid in recipients {
        let _ =
            UserNotificationService::ensure_postmortem_mention_setting(&deps.pool, project_id, uid)
                .await;

        let mut vars = Map::new();
        vars.insert("subject".to_string(), Value::String(subject.clone()));
        vars.insert("message".to_string(), Value::String(body_msg.clone()));
        vars.insert("body".to_string(), Value::String(body_msg.clone()));
        vars.insert(
            "ctaText".to_string(),
            Value::String("View Postmortem".to_string()),
        );
        vars.insert("ctaUrl".to_string(), Value::String(postmortem_url.clone()));

        let mention_wa = build_whatsapp_template_message(
            WhatsAppTemplateId::IncidentNotePostedOwnerNotification,
            [
                ("incident_number", incident_number_for_wa.clone()),
                ("incident_title", title.clone()),
                ("incident_link", postmortem_url.clone()),
            ],
        );
        let req = SendUserNotificationRequest {
            project_id,
            user_id: uid,
            event_type: EVENT_POSTMORTEM_MENTION.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: format!("OneUptime: {subject}. {postmortem_url}"),
            call_message: format!("This is a notification from OneUptime. {subject}."),
            push_title: subject.clone(),
            push_body: if excerpt.is_empty() {
                format!("Open the postmortem for {incident_name}.")
            } else {
                excerpt.clone()
            },
            push_url: Some(postmortem_url.clone()),
            whatsapp: Some(UserWhatsAppPayload {
                template_key: mention_wa.template_key,
                body_template: mention_wa.body_template,
                var_order: mention_wa.ordered_param_names,
                vars: mention_wa.variables,
                preview_text: mention_wa.preview_text,
            }),
            telegram_html: None,
            workspace_markdown: Some(body_msg.clone()),
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(uid),
                incident_id: Some(incident_id),
                ..NotificationAbout::default()
            },
        };
        if let Err(err) = notif_service.send_user_notification(&req).await {
            tracing::warn!(
                incident_id = %incident_id,
                user_id = %uid,
                "Failed to deliver postmortem mention notification: {err}"
            );
        }
    }
    Ok(())
}

/// Settles collaborative `IncidentPostmortemDocument` records via `ou-realtime`'s
/// Yjs CRDT engine (`PgPostmortemDocumentStore::settle_due_documents`): folds
/// pending edits into compacted Yjs state, writes Markdown back to
/// `Incident.postmortemNote`, closes idle editing sessions (2m idle), records
/// `IncidentPostmortemVersion` + `IncidentFeed`, and dispatches author-attributed
/// mention notifications (#14085, #14118, #14089).
async fn settle_postmortem_documents(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let write_back_before = now
        - ChronoDuration::milliseconds(
            i64::try_from(POSTMORTEM_WRITE_BACK_MAX_WAIT_MS).unwrap_or(20_000),
        );
    let idle_before = now
        - ChronoDuration::milliseconds(
            i64::try_from(POSTMORTEM_EDITING_SESSION_IDLE_MS).unwrap_or(120_000),
        );
    let dashboard_url = format!("{}/dashboard", deps.public_base_url());
    let store = PgPostmortemDocumentStore::new(deps.pool.clone())
        .with_dashboard_url(dashboard_url)
        .with_mention_notifier(Arc::new(WorkerPostmortemMentionNotifier::new(deps.clone())));

    let settled = store
        .settle_due_documents(
            write_back_before,
            idle_before,
            MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
        )
        .await
        .map_err(|err| HandlerError::Failed(format!("PostmortemDocument:Settle failed: {err}")))?;

    Ok(u64::try_from(settled.len()).unwrap_or(0))
}

fn parse_uuid_json_array(value: Option<Value>) -> Vec<Uuid> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s.trim()).ok()))
        .collect()
}

/// Atomically claims pending `IncidentPostmortemComment` mentions (`FOR UPDATE SKIP LOCKED`),
/// merges `mentionedUserIds` into `notifiedUserIds`, and notifies newly mentioned project
/// members (respecting private incident access controls) via [`UserNotificationService`].
async fn send_postmortem_mention_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let rows = sqlx::query(
        r#"WITH claimed AS (
               SELECT "_id", COALESCE("notifiedUserIds", '[]'::jsonb) AS "toldBefore"
               FROM "IncidentPostmortemComment"
               WHERE "deletedAt" IS NULL
                 AND "isMentionNotificationPending" = TRUE
               ORDER BY "_id" ASC
               LIMIT $1
               FOR UPDATE SKIP LOCKED
           )
           UPDATE "IncidentPostmortemComment" AS c
           SET "isMentionNotificationPending" = FALSE,
               "notifiedUserIds" = (
                   SELECT COALESCE(jsonb_agg(DISTINCT elem), '[]'::jsonb)
                   FROM jsonb_array_elements(
                       COALESCE(c."notifiedUserIds", '[]'::jsonb)
                       || COALESCE(c."mentionedUserIds", '[]'::jsonb)
                   ) AS elem
               ),
               "updatedAt" = NOW(),
               "version" = c."version" + 1
           FROM claimed
           WHERE c."_id" = claimed."_id"
           RETURNING c."_id", c."projectId", c."incidentId", c."createdByUserId",
                     c."note", c."mentionedUserIds", claimed."toldBefore""#,
    )
    .bind(POSTMORTEM_COMMENT_MENTION_BATCH)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut processed = 0u64;
    for row in rows {
        processed = processed.saturating_add(1);
        if deadline.has_passed() {
            continue;
        }
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
        let author_id: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
        let note: String = row.try_get("note").unwrap_or_default();
        let mentioned = parse_uuid_json_array(row.try_get("mentionedUserIds").ok().flatten());
        let told_before: HashSet<Uuid> =
            parse_uuid_json_array(row.try_get("toldBefore").ok().flatten())
                .into_iter()
                .collect();

        let to_tell: Vec<Uuid> = mentioned
            .into_iter()
            .filter(|uid| !told_before.contains(uid) && author_id != Some(*uid))
            .collect();
        if !to_tell.is_empty() {
            if let Err(err) = deliver_postmortem_mention_notifications(
                deps,
                project_id,
                incident_id,
                author_id,
                &to_tell,
                &note,
            )
            .await
            {
                tracing::warn!(
                    incident_id = %incident_id,
                    "Failed to send postmortem comment mention notifications: {err}"
                );
            }
        }
    }
    Ok(processed)
}
