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
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

const RETENTION_BATCH_SIZE: i64 = 100;
const MAX_RETENTION_BATCHES_PER_PROJECT: usize = 50;
const RETENTION_PROJECTS_PER_PAGE: i64 = 100;
const RETENTION_TIME_BUDGET: StdDuration = StdDuration::from_secs(10 * 60);
const RETENTION_CURSOR_TTL: StdDuration = StdDuration::from_secs(30 * 24 * 60 * 60);
const POSTMORTEM_COMMENT_MENTION_BATCH: i64 = 200;
const POSTMORTEM_EXCERPT_MAX_CHARS: usize = 280;

/// Registers executors for the `ou-workers`-owned [`JobDomain::Incident`],
/// [`JobDomain::Alert`], [`JobDomain::IncidentEpisode`], and
/// [`JobDomain::Postmortem`] jobs.
///
/// Episode auto-resolve / inactivity resolution, alert-incident rule evaluation,
/// and SLA breach / note reminder jobs are owned by `ou-domain-incidents`
/// (`RUN_BY_A_DOMAIN_CRATE`).
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(IncidentsExecutor { deps: deps.clone() });
    for domain in [
        JobDomain::Incident,
        JobDomain::Alert,
        JobDomain::IncidentEpisode,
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
            "AlertEpisode:AutoResolve"
            | "AlertEpisode:ResolveInactiveEpisodes"
            | "IncidentEpisode:AutoResolve"
            | "IncidentEpisode:ResolveInactiveEpisodes"
            | "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp"
            | "IncidentSla:CheckSlaBreaches"
            | "IncidentSla:SendNoteReminders" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by ou_domain_incidents, which this process did not register.",
                    spec.name
                )));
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
struct ResolvedRetentionTables {
    cursor_kind: &'static str,
    retention_col: &'static str,
    record_table: &'static str,
    state_col: &'static str,
    timeline_table: &'static str,
    timeline_record_col: &'static str,
    member_table: &'static str,
    member_record_col: &'static str,
    member_episode_col: &'static str,
    episode_table: &'static str,
    episode_state_col: &'static str,
    episode_count_col: &'static str,
    episode_timeline_table: &'static str,
    episode_timeline_col: &'static str,
}

impl ResolvedRetentionTables {
    fn for_kind(kind: ResolvedRetentionKind) -> Self {
        match kind {
            ResolvedRetentionKind::Incident => Self {
                cursor_kind: "incident",
                retention_col: "incidentRetentionInDays",
                record_table: "Incident",
                state_col: "currentIncidentStateId",
                timeline_table: "IncidentStateTimeline",
                timeline_record_col: "incidentId",
                member_table: "IncidentEpisodeMember",
                member_record_col: "incidentId",
                member_episode_col: "incidentEpisodeId",
                episode_table: "IncidentEpisode",
                episode_state_col: "currentIncidentStateId",
                episode_count_col: "incidentCount",
                episode_timeline_table: "IncidentEpisodeStateTimeline",
                episode_timeline_col: "incidentEpisodeId",
            },
            ResolvedRetentionKind::Alert => Self {
                cursor_kind: "alert",
                retention_col: "alertRetentionInDays",
                record_table: "Alert",
                state_col: "currentAlertStateId",
                timeline_table: "AlertStateTimeline",
                timeline_record_col: "alertId",
                member_table: "AlertEpisodeMember",
                member_record_col: "alertId",
                member_episode_col: "alertEpisodeId",
                episode_table: "AlertEpisode",
                episode_state_col: "currentAlertStateId",
                episode_count_col: "alertCount",
                episode_timeline_table: "AlertEpisodeStateTimeline",
                episode_timeline_col: "alertEpisodeId",
            },
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn purge_project_resolved_record_batches(
    pool: &PgPool,
    kind: ResolvedRetentionKind,
    tables: &ResolvedRetentionTables,
    project_id: Uuid,
    resolved_states: &[Uuid],
    kept_pm_ids: &[Uuid],
    cutoff: DateTime<Utc>,
    is_out_of_time: &(dyn Fn() -> bool + Sync),
) -> (u64, HashSet<Uuid>) {
    let mut deleted_total = 0u64;
    let mut touched_episode_ids: HashSet<Uuid> = HashSet::new();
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

    for batch in 0..MAX_RETENTION_BATCHES_PER_PROJECT {
        if batch > 0 && is_out_of_time() {
            break;
        }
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
               LIMIT $4"#,
            record_table = tables.record_table,
            state_col = tables.state_col,
            timeline_table = tables.timeline_table,
            timeline_record_col = tables.timeline_record_col,
            member_table = tables.member_table,
            episode_table = tables.episode_table,
            member_episode_col = tables.member_episode_col,
            member_record_col = tables.member_record_col,
        );

        let due_ids_res: Result<Vec<Uuid>, sqlx::Error> =
            if kind == ResolvedRetentionKind::Incident && !kept_pm_ids.is_empty() {
                sqlx::query_scalar(sqlx::AssertSqlSafe(select_sql.as_str()))
                    .bind(project_id)
                    .bind(resolved_states)
                    .bind(cutoff)
                    .bind(RETENTION_BATCH_SIZE)
                    .bind(kept_pm_ids)
                    .fetch_all(pool)
                    .await
            } else {
                sqlx::query_scalar(sqlx::AssertSqlSafe(select_sql.as_str()))
                    .bind(project_id)
                    .bind(resolved_states)
                    .bind(cutoff)
                    .bind(RETENTION_BATCH_SIZE)
                    .fetch_all(pool)
                    .await
            };

        let due_ids = match due_ids_res {
            Ok(ids) => ids,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    table = tables.record_table,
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

        let ep_of_records_sql = format!(
            r#"SELECT DISTINCT m."{member_episode_col}"
               FROM "{member_table}" AS m
               WHERE m."{member_record_col}" = ANY($1::uuid[])
                 AND m."deletedAt" IS NULL"#,
            member_episode_col = tables.member_episode_col,
            member_table = tables.member_table,
            member_record_col = tables.member_record_col,
        );
        match sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(ep_of_records_sql.as_str()))
            .bind(&due_ids)
            .fetch_all(pool)
            .await
        {
            Ok(ep_ids) => touched_episode_ids.extend(ep_ids),
            Err(err) => {
                tracing::warn!(
                    project_id = %project_id,
                    table = tables.member_table,
                    error = %err,
                    "Resolved record retention failed to look up episodes of deleted records"
                );
            }
        }

        let del_sql = format!(
            r#"DELETE FROM "{record_table}"
               WHERE "_id" = ANY($1::uuid[])
                 AND "projectId" = $2
                 AND "{state_col}" = ANY($3::uuid[])"#,
            record_table = tables.record_table,
            state_col = tables.state_col,
        );
        let deleted = match sqlx::query(sqlx::AssertSqlSafe(del_sql.as_str()))
            .bind(&due_ids)
            .bind(project_id)
            .bind(resolved_states)
            .execute(pool)
            .await
        {
            Ok(res) => res.rows_affected(),
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    table = tables.record_table,
                    error = %err,
                    "Resolved record retention delete failed; skipping remaining batches for project"
                );
                break;
            }
        };
        deleted_total = deleted_total.saturating_add(deleted);

        if i64::try_from(fetched_len).unwrap_or(0) < RETENTION_BATCH_SIZE || deleted == 0 {
            break;
        }
    }

    (deleted_total, touched_episode_ids)
}

#[allow(clippy::too_many_arguments)]
async fn purge_project_resolved_episodes_and_refresh(
    pool: &PgPool,
    kind: ResolvedRetentionKind,
    tables: &ResolvedRetentionTables,
    project_id: Uuid,
    resolved_states: &[Uuid],
    keep_completed: bool,
    cutoff: DateTime<Utc>,
    touched_episode_ids: HashSet<Uuid>,
    is_out_of_time: &(dyn Fn() -> bool + Sync),
) -> u64 {
    let mut deleted_total = 0u64;
    let mut deleted_episode_ids: HashSet<Uuid> = HashSet::new();

    for _ in 0..MAX_RETENTION_BATCHES_PER_PROJECT {
        if is_out_of_time() {
            break;
        }
        let ep_pm_filter = if kind == ResolvedRetentionKind::Incident && keep_completed {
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
               LIMIT $4"#,
            episode_table = tables.episode_table,
            episode_state_col = tables.episode_state_col,
            episode_timeline_table = tables.episode_timeline_table,
            episode_timeline_col = tables.episode_timeline_col,
            member_table = tables.member_table,
            member_episode_col = tables.member_episode_col,
        );
        let ep_ids =
            match sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(ep_select_sql.as_str()))
                .bind(project_id)
                .bind(resolved_states)
                .bind(cutoff)
                .bind(RETENTION_BATCH_SIZE)
                .fetch_all(pool)
                .await
            {
                Ok(ids) => ids,
                Err(err) => {
                    tracing::error!(
                        project_id = %project_id,
                        table = tables.episode_table,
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
                 AND "{episode_state_col}" = ANY($3::uuid[])"#,
            episode_table = tables.episode_table,
            episode_state_col = tables.episode_state_col,
        );
        let deleted = match sqlx::query(sqlx::AssertSqlSafe(ep_del_sql.as_str()))
            .bind(&ep_ids)
            .bind(project_id)
            .bind(resolved_states)
            .execute(pool)
            .await
        {
            Ok(res) => res.rows_affected(),
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    table = tables.episode_table,
                    error = %err,
                    "Resolved episode retention delete failed"
                );
                break;
            }
        };
        deleted_total = deleted_total.saturating_add(deleted);
        deleted_episode_ids.extend(ep_ids);
        if i64::try_from(fetched_len).unwrap_or(0) < RETENTION_BATCH_SIZE || deleted == 0 {
            break;
        }
    }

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
                 AND e."deletedAt" IS NULL"#,
            episode_table = tables.episode_table,
            episode_count_col = tables.episode_count_col,
            member_table = tables.member_table,
            member_episode_col = tables.member_episode_col,
        );
        if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(refresh_sql.as_str()))
            .bind(&surviving_ep_ids)
            .bind(project_id)
            .execute(pool)
            .await
        {
            tracing::error!(
                project_id = %project_id,
                table = tables.episode_table,
                count = surviving_ep_ids.len(),
                error = %err,
                "Resolved record retention failed to refresh surviving episode member counts"
            );
        }
    }

    deleted_total
}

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
    let tables = ResolvedRetentionTables::for_kind(kind);

    // Resume after the last project started by the previous run, wrapping around
    // so projects later in UUID order are never starved on large installs (`#8896`).
    let cursor_key = format!("resolved-record-retention-cursor:{}", tables.cursor_kind);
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
            let retention_col = tables.retention_col;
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
                let (deleted_records, touched_episode_ids) = purge_project_resolved_record_batches(
                    &deps.pool,
                    kind,
                    &tables,
                    project_id,
                    &resolved_states,
                    &kept_pm_ids,
                    cutoff,
                    &is_out_of_time,
                )
                .await;
                total_deleted = total_deleted.saturating_add(deleted_records);

                let deleted_episodes = purge_project_resolved_episodes_and_refresh(
                    &deps.pool,
                    kind,
                    &tables,
                    project_id,
                    &resolved_states,
                    keep_completed,
                    cutoff,
                    touched_episode_ids,
                    &is_out_of_time,
                )
                .await;
                total_deleted = total_deleted.saturating_add(deleted_episodes);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::find_job_spec;
    use crate::execution::DeadlineReason;
    use crate::test_helpers::{capture_mail_service, seed_row, test_deps};
    use chrono::Duration as ChronoDuration;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn clip_excerpt_and_uuid_array_helpers_handle_edge_cases() {
        assert_eq!(clip_excerpt("  hello   world  ", 20), "hello world");
        assert_eq!(clip_excerpt("one two three four", 7), "one two...");
        let id = Uuid::new_v4();
        assert_eq!(
            parse_uuid_array_json(Some(&json!([id.to_string(), "not-a-uuid"]))),
            vec![id]
        );
        assert!(parse_uuid_array_json(None).is_empty());
    }

    #[tokio::test]
    async fn live_resolved_retention_and_postmortem_mentions_with_private_filtering(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let (mail_svc, sent_emails) = capture_mail_service(&pool, false);
        let deps = test_deps(pool.clone()).with_mail_service(mail_svc);
        let deadline = JobDeadline::with_timeout(Duration::from_secs(30));

        let proj_id = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "Project",
                json!({
                    "name": "IncRetProj",
                    "incidentRetentionInDays": 7,
                    "alertRetentionInDays": 7,
                    "keepIncidentsWithCompletedPostmortem": false
                }),
            )
            .await?,
        )?;
        let pid_str = proj_id.to_string();

        let inc_sev = seed_row(
            &pool,
            &pid_str,
            "IncidentSeverity",
            json!({ "name": "Sev1", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let inc_resolved = seed_row(
            &pool,
            &pid_str,
            "IncidentState",
            json!({ "name": "Resolved", "color": "#10b981", "order": 2, "isResolvedState": true }),
        )
        .await?;
        let inc_open = seed_row(
            &pool,
            &pid_str,
            "IncidentState",
            json!({ "name": "Open", "color": "#f59e0b", "order": 1, "isResolvedState": false }),
        )
        .await?;
        let alrt_sev = seed_row(
            &pool,
            &pid_str,
            "AlertSeverity",
            json!({ "name": "High", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let alrt_resolved = seed_row(
            &pool,
            &pid_str,
            "AlertState",
            json!({ "name": "Resolved", "color": "#10b981", "order": 2, "isResolvedState": true }),
        )
        .await?;

        // Seed an old resolved incident inside a surviving episode (resolvedAt = old_at,
        // kept alive because it also has a recent incident, so its incidentCount refreshes 2 -> 1!)
        // plus an empty old resolved episode (deleted!).
        let old_at = now - ChronoDuration::days(30);
        let old_inc = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Incident",
                json!({
                    "title": "Old Resolved Inc",
                    "incidentNumber": 1,
                    "incidentSeverityId": inc_sev,
                    "currentIncidentStateId": inc_resolved,
                    "updatedAt": old_at,
                    "createdAt": old_at
                }),
            )
            .await?,
        )?;
        let recent_inc = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Incident",
                json!({
                    "title": "Recent Open Inc",
                    "incidentNumber": 2,
                    "incidentSeverityId": inc_sev,
                    "currentIncidentStateId": inc_open
                }),
            )
            .await?,
        )?;
        let open_ep = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "IncidentEpisode",
                json!({
                    "title": "Surviving Ep",
                    "episodeNumber": 1,
                    "incidentSeverityId": inc_sev,
                    "currentIncidentStateId": inc_open,
                    "resolvedAt": old_at,
                    "incidentCount": 2
                }),
            )
            .await?,
        )?;
        seed_row(
            &pool,
            &pid_str,
            "IncidentEpisodeMember",
            json!({
                "incidentEpisodeId": open_ep,
                "incidentId": old_inc,
                "addedBy": "manual",
                "isFirstMembership": true,
                "isOwnerNotifiedOfIncidentAdded": true
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "IncidentEpisodeMember",
            json!({
                "incidentEpisodeId": open_ep,
                "incidentId": recent_inc,
                "addedBy": "manual",
                "isFirstMembership": false,
                "isOwnerNotifiedOfIncidentAdded": true
            }),
        )
        .await?;
        let old_res_ep = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "IncidentEpisode",
                json!({
                    "title": "Old Resolved Ep",
                    "episodeNumber": 2,
                    "incidentSeverityId": inc_sev,
                    "currentIncidentStateId": inc_resolved,
                    "resolvedAt": old_at,
                    "updatedAt": old_at,
                    "createdAt": old_at
                }),
            )
            .await?,
        )?;
        let old_alert = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Alert",
                json!({
                    "title": "Old Resolved Alert",
                    "alertNumber": 1,
                    "alertSeverityId": alrt_sev,
                    "currentAlertStateId": alrt_resolved,
                    "updatedAt": old_at,
                    "createdAt": old_at
                }),
            )
            .await?,
        )?;
        // Seed state timelines at old_at so retention knows when each record/episode was resolved
        seed_row(
            &pool,
            &pid_str,
            "IncidentStateTimeline",
            json!({
                "incidentId": old_inc,
                "incidentStateId": inc_resolved,
                "startsAt": old_at,
                "createdAt": old_at
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "IncidentEpisodeStateTimeline",
            json!({
                "incidentEpisodeId": old_res_ep,
                "incidentStateId": inc_resolved,
                "startsAt": old_at,
                "createdAt": old_at
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "AlertStateTimeline",
            json!({
                "alertId": old_alert,
                "alertStateId": alrt_resolved,
                "startsAt": old_at,
                "createdAt": old_at
            }),
        )
        .await?;

        // Pre-seed retention cursor to exercise 2-leg wraparound!
        deps.cache
            .set(
                "resolved-record-retention-cursor:incident",
                proj_id.to_string(),
                Duration::from_secs(60),
            )
            .await
            .ok();

        let del_inc = delete_resolved_incidents(&deps, &deadline).await?;
        assert!(
            del_inc >= 2,
            "expected old incident + old resolved episode deleted, got {del_inc}"
        );
        let del_alrt = delete_resolved_alerts(&deps, &deadline).await?;
        assert!(del_alrt >= 1);

        // Surviving episode count refreshed from 2 -> 1
        let ep_count: i32 =
            sqlx::query_scalar(r#"SELECT "incidentCount" FROM "IncidentEpisode" WHERE "_id" = $1"#)
                .bind(open_ep)
                .fetch_one(&pool)
                .await?;
        assert_eq!(ep_count, 1);

        // 2. Postmortem mentions: private incident filters to owner/member only, plus comment mention job & WorkerPostmortemMentionNotifier
        let author = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "User",
                json!({ "email": "auth@example.com", "name": "Author" }),
            )
            .await?,
        )?;
        let owner = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "User",
                json!({ "email": "own@example.com", "name": "Owner" }),
            )
            .await?,
        )?;
        let non_owner = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "User",
                json!({ "email": "other@example.com", "name": "Other" }),
            )
            .await?,
        )?;
        let team_id = seed_row(&pool, &pid_str, "Team", json!({ "name": "Eng" })).await?;
        for uid in [author, owner, non_owner] {
            seed_row(
                &pool,
                &pid_str,
                "TeamMember",
                json!({ "teamId": team_id, "userId": uid, "hasAcceptedInvitation": true }),
            )
            .await?;
        }
        seed_row(
            &pool,
            &pid_str,
            "UserEmail",
            json!({ "userId": owner, "email": "own@example.com", "verificationCode": "1", "isVerified": true }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "UserEmail",
            json!({ "userId": non_owner, "email": "other@example.com", "verificationCode": "1", "isVerified": true }),
        )
        .await?;

        let priv_inc = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Incident",
                json!({
                    "title": "Private Sec Incident",
                    "incidentNumber": 99,
                    "isPrivate": true,
                    "incidentSeverityId": inc_sev,
                    "currentIncidentStateId": inc_open
                }),
            )
            .await?,
        )?;
        seed_row(
            &pool,
            &pid_str,
            "IncidentOwnerUser",
            json!({ "incidentId": priv_inc, "userId": owner }),
        )
        .await?;

        // Mention both owner and non_owner via WorkerPostmortemMentionNotifier -> only owner receives email!
        let notifier = WorkerPostmortemMentionNotifier::new(deps.clone());
        notifier
            .notify(&PostmortemMentionDispatch {
                project_id: pid_str.clone(),
                incident_id: priv_inc.to_string(),
                mentioned_by_user_id: Some(author.to_string()),
                user_ids: vec![author.to_string(), owner.to_string(), non_owner.to_string()],
                context_text: "Please review this private postmortem section.".to_string(),
            })
            .await
            .map_err(|e| format!("notify err: {e}"))?;
        // Invalid UUIDs are cleanly ignored
        notifier
            .notify(&PostmortemMentionDispatch {
                project_id: "not-uuid".to_string(),
                incident_id: priv_inc.to_string(),
                mentioned_by_user_id: None,
                user_ids: Vec::new(),
                context_text: String::new(),
            })
            .await
            .map_err(|e| format!("notify err: {e}"))?;
        assert_eq!(sent_emails.lock().await.len(), 1);

        // IncidentPostmortemComment mention job
        seed_row(
            &pool,
            &pid_str,
            "IncidentPostmortemComment",
            json!({
                "incidentId": priv_inc,
                "createdByUserId": author,
                "note": "Check timeline @owner",
                "mentionedUserIds": [owner.to_string(), author.to_string()],
                "notifiedUserIds": [],
                "isMentionNotificationPending": true,
                "isResolved": false
            }),
        )
        .await?;
        let comment_spec = find_job_spec("PostmortemComment:SendMentionNotifications", false)
            .ok_or("comment mention spec missing")?;
        let exec = IncidentsExecutor::new(deps.clone());
        let ctx = WorkerJobContext::new(
            comment_spec.name,
            comment_spec.queue,
            json!({}),
            deadline.clone(),
        );
        let res = exec.execute(comment_spec, &ctx).await?;
        assert_eq!(res.records_processed, 1);
        assert_eq!(sent_emails.lock().await.len(), 2);

        // Additional mention delivery branches: empty mentions, missing incident, prefix + no author + empty excerpt + public incident
        deliver_postmortem_mention_notifications(&deps, proj_id, priv_inc, None, &[], "").await?;
        deliver_postmortem_mention_notifications(
            &deps,
            proj_id,
            Uuid::new_v4(),
            None,
            &[owner],
            "",
        )
        .await?;
        let pub_inc = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Incident",
                json!({
                    "title": "Public Inc",
                    "incidentNumber": 100,
                    "incidentNumberWithPrefix": "INC-100",
                    "isPrivate": false,
                    "incidentSeverityId": inc_sev,
                    "currentIncidentStateId": inc_open
                }),
            )
            .await?,
        )?;
        deliver_postmortem_mention_notifications(&deps, proj_id, pub_inc, None, &[owner], "")
            .await?;
        assert_eq!(sent_emails.lock().await.len(), 3);

        // Server-wide max retention + project without resolved states + keep_completed=false + chosen_pm_ids
        let proj_no_states = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "Project",
                json!({
                    "name": "NoStates",
                    "slug": "no-states",
                    "keepIncidentsWithCompletedPostmortem": false
                }),
            )
            .await?,
        )?;
        let _ = proj_no_states;
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "maxIncidentRetentionInDays", "maxAlertRetentionInDays", "version")
               VALUES ($1, 14, 14, 1)
               ON CONFLICT ("_id") DO UPDATE SET "maxIncidentRetentionInDays" = 14, "maxAlertRetentionInDays" = 14"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        let chosen_id = Uuid::new_v4();
        assert!(
            kept_postmortem_status_ids_for_project(&pool, proj_id, false, &[])
                .await?
                .is_empty()
        );
        assert_eq!(
            kept_postmortem_status_ids_for_project(&pool, proj_id, true, &[chosen_id]).await?,
            vec![chosen_id]
        );
        assert_eq!(delete_resolved_incidents(&deps, &deadline).await?, 0);
        assert_eq!(delete_resolved_alerts(&deps, &deadline).await?, 0);

        // PostmortemDocument:Settle (empty run) + expired deadline guards across all jobs
        let settle_spec =
            find_job_spec("PostmortemDocument:Settle", false).ok_or("settle spec missing")?;
        let c = WorkerJobContext::new(settle_spec.name, settle_spec.queue, json!({}), deadline);
        assert_eq!(exec.execute(settle_spec, &c).await?.records_processed, 0);

        let expired = JobDeadline::none();
        expired.end(DeadlineReason::Timeout("expired".into()));
        assert_eq!(delete_resolved_incidents(&deps, &expired).await?, 0);
        assert_eq!(delete_resolved_alerts(&deps, &expired).await?, 0);
        assert_eq!(settle_postmortem_documents(&deps, &expired).await?, 0);
        assert_eq!(
            send_postmortem_mention_notifications(&deps, &expired).await?,
            0
        );

        // Domain-crate-owned incident jobs return refusal error when executed here
        for refused_name in [
            "AlertEpisode:AutoResolve",
            "IncidentEpisode:AutoResolve",
            "AlertIncidentRule:DeclareIncidentsWhenWaitIsUp",
            "IncidentSla:CheckSlaBreaches",
        ] {
            let sp = find_job_spec(refused_name, false).ok_or("refused spec missing")?;
            let c = WorkerJobContext::new(sp.name, sp.queue, json!({}), JobDeadline::none());
            assert!(exec.execute(sp, &c).await.is_err());
        }

        Ok(())
    }
}
