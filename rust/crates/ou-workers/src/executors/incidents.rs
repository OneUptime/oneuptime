//! Production executors for incident, alert, episode, alert-incident rule,
//! incident SLA, and postmortem worker jobs (7 domains, 20 core jobs).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::{CronRunReport, JobDeadline};
use crate::executors::postmortem_mentions::{
    send_postmortem_mention_notifications, CommentMentionNotice,
};
use crate::executors::status_page_subscribers::{
    run_subscriber_notification_job, SubscriberNotificationJobKind,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::owed_notices::register_notice;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{find_table, DeleteBy, InteractionProps};
use ou_model_hooks::feed_posts::{entry_message, EntryAuthor};
use ou_realtime::postmortem::{
    PgPostmortemDocumentStore, PostmortemDocumentStore, PostmortemFeedCreated,
    PostmortemFeedNotifier, PostmortemMentionDispatch, MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
    POSTMORTEM_EDITING_SESSION_IDLE_MS, POSTMORTEM_WRITE_BACK_MAX_WAIT_MS,
};
use ou_realtime::{publish_postmortem_settle_effects, RealtimeBus};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

const RETENTION_BATCH_SIZE: i64 = 100;
const MAX_RETENTION_BATCHES_PER_PROJECT: usize = 50;
const RETENTION_PROJECTS_PER_PAGE: i64 = 100;
pub(crate) const RETENTION_TIME_BUDGET: StdDuration = StdDuration::from_secs(10 * 60);
const RETENTION_CURSOR_TTL: StdDuration = StdDuration::from_secs(30 * 24 * 60 * 60);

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
    register_notice::<PostmortemMentionDispatch>(registry, deps);
    register_notice::<CommentMentionNotice>(registry, deps);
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
                delete_resolved_incidents(&self.deps, &ctx.deadline, &ctx.report).await?
            }
            "Alert:DeleteResolvedAlerts" => {
                delete_resolved_alerts(&self.deps, &ctx.deadline, &ctx.report).await?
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

pub(super) fn parse_uuid_array_json(value: Option<&Value>) -> Vec<Uuid> {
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

/// The tables of a kind of record that is deleted once it is older than its project keeps, and
/// what their columns are called.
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
                episode_timeline_table: "AlertEpisodeStateTimeline",
                episode_timeline_col: "alertEpisodeId",
            },
        }
    }
}

struct ProjectRetentionCtx<'a> {
    deps: &'a ExecutorDeps,
    kind: ResolvedRetentionKind,
    tables: &'a ResolvedRetentionTables,
    project_id: Uuid,
    resolved_states: &'a [Uuid],
    cutoff: DateTime<Utc>,
    is_out_of_time: &'a (dyn Fn() -> bool + Sync),
}

async fn hard_delete_resolved_batch(
    ctx: &ProjectRetentionCtx<'_>,
    (table_name, state_col): (&str, &str),
    ids: &[Uuid],
) -> Result<u64, String> {
    let table =
        find_table(table_name).ok_or_else(|| format!("{table_name} is no table of the schema"))?;
    let includes = |ids: &[Uuid]| {
        json!({
            "_type": "Includes",
            "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        })
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    query.insert("_id".to_string(), includes(ids));
    query.insert(state_col.to_string(), includes(ctx.resolved_states));
    let mut delete_by = DeleteBy::new(query, InteractionProps::root());
    delete_by.limit = u32::try_from(ids.len()).unwrap_or(100);
    (ctx.deps.service.hard_delete_by(table, delete_by).await).map_err(|err| err.to_string())
}

/// Deletes what `select_sql` finds of `table`, a batch at a time, until nothing is left, the time
/// is up or the project has had its share: at least one batch. The delete itself counts the
/// episodes that lose records again. Returns how many it deleted, and why it stopped early.
async fn delete_in_batches(
    ctx: &ProjectRetentionCtx<'_>,
    (table, state_col): (&'static str, &'static str),
    select_sql: &str,
    kept_postmortem_ids: Option<&[Uuid]>,
) -> (u64, Option<String>) {
    let mut deleted_total = 0u64;
    for _ in 0..MAX_RETENTION_BATCHES_PER_PROJECT {
        let mut due = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(select_sql))
            .bind(ctx.project_id)
            .bind(ctx.resolved_states)
            .bind(ctx.cutoff)
            .bind(RETENTION_BATCH_SIZE);
        if let Some(kept) = kept_postmortem_ids {
            due = due.bind(kept);
        }
        let batch = async {
            let ids = (due.fetch_all(&ctx.deps.pool).await).map_err(|error| error.to_string())?;
            if ids.is_empty() {
                return Ok((0, 0));
            }
            let deleted = hard_delete_resolved_batch(ctx, (table, state_col), &ids).await?;
            Ok::<_, String>((ids.len(), deleted))
        };
        let (found, deleted) = match batch.await {
            Ok(batch) => batch,
            Err(error) => {
                tracing::error!(
                    project_id = %ctx.project_id,
                    table,
                    error,
                    "What is older than a project keeps could not be deleted; the next run goes on"
                );
                return (deleted_total, Some(error));
            }
        };
        deleted_total = deleted_total.saturating_add(deleted);
        let is_last = i64::try_from(found).unwrap_or(0) < RETENTION_BATCH_SIZE || deleted == 0;
        if is_last || (ctx.is_out_of_time)() {
            break;
        }
    }
    (deleted_total, None)
}

/// Deletes the project's incidents or alerts that were resolved before the cutoff.
async fn delete_records_of_project(
    ctx: &ProjectRetentionCtx<'_>,
    kept_pm_ids: &[Uuid],
) -> (u64, Option<String>) {
    let kept = (!kept_pm_ids.is_empty()).then_some(kept_pm_ids);
    let extra_filter = match (ctx.kind, kept) {
        (ResolvedRetentionKind::Incident, Some(_)) => {
            r#"AND (r."postmortemStatusId" IS NULL OR NOT (r."postmortemStatusId" = ANY($5::uuid[])))"#
        }
        (ResolvedRetentionKind::Incident, None) => "",
        (ResolvedRetentionKind::Alert, _) => {
            r#"AND NOT EXISTS (
                   SELECT 1
                   FROM "IncidentAlert" AS l
                   INNER JOIN "Incident" AS inc ON inc."_id" = l."incidentId"
                   WHERE l."alertId" = r."_id"
                     AND l."deletedAt" IS NULL
                     AND inc."deletedAt" IS NULL
               )"#
        }
    };
    let ResolvedRetentionTables {
        record_table,
        state_col,
        timeline_table,
        timeline_record_col,
        member_table,
        member_record_col,
        member_episode_col,
        episode_table,
        ..
    } = *ctx.tables;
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
    delete_in_batches(ctx, (record_table, state_col), &select_sql, kept).await
}

/// Deletes the project's episodes that were resolved before the cutoff and hold nothing any more.
async fn delete_episodes_of_project(
    ctx: &ProjectRetentionCtx<'_>,
    keep_completed: bool,
) -> (u64, Option<String>) {
    let ep_pm_filter = if ctx.kind == ResolvedRetentionKind::Incident && keep_completed {
        r#"AND COALESCE(btrim(e."postmortemNote"), '') = ''"#
    } else {
        ""
    };
    let ResolvedRetentionTables {
        episode_table,
        episode_state_col,
        episode_timeline_table,
        episode_timeline_col,
        member_table,
        member_episode_col,
        ..
    } = *ctx.tables;
    let select_sql = format!(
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
    delete_in_batches(ctx, (episode_table, episode_state_col), &select_sql, None).await
}

/// Deletes for good the incidents or the alerts that were resolved longer ago than their project
/// keeps them, and the episodes that hold nothing any more (Node's `ResolvedRecordRetention.ts`,
/// #14397):
/// - a project keeps them for its own number of days, or the server's where that is shorter;
/// - resolved is the project's resolved state, and any after it ("Closed"), since the moment that
///   the state timeline names;
/// - an incident stays whose postmortem is in a status that the project keeps, as does an alert
///   that is linked to an incident, and what is in an episode that is open or was resolved later.
async fn purge_resolved_records(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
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
    let mut projects_attempted = 0u64;
    let mut failed_projects = 0u64;
    let mut first_error: Option<String> = None;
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
                projects_attempted = projects_attempted.saturating_add(1);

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
                        failed_projects = failed_projects.saturating_add(1);
                        if first_error.is_none() {
                            first_error = Some(err.to_string());
                        }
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
                            failed_projects = failed_projects.saturating_add(1);
                            if first_error.is_none() {
                                first_error = Some(err.to_string());
                            }
                            continue;
                        }
                    }
                } else {
                    Vec::new()
                };

                let cutoff = ou_tz::earlier(now, ChronoDuration::try_days(effective_days));
                let project_ctx = ProjectRetentionCtx {
                    deps,
                    kind,
                    tables: &tables,
                    project_id,
                    resolved_states: &resolved_states,
                    cutoff,
                    is_out_of_time: &is_out_of_time,
                };
                let (deleted_records, record_err) =
                    delete_records_of_project(&project_ctx, &kept_pm_ids).await;
                let (deleted_episodes, episode_err) = if is_out_of_time() {
                    (0, None)
                } else {
                    delete_episodes_of_project(&project_ctx, keep_completed).await
                };
                total_deleted = total_deleted
                    .saturating_add(deleted_records)
                    .saturating_add(deleted_episodes);

                if let Some(err) = record_err.or(episode_err) {
                    failed_projects = failed_projects.saturating_add(1);
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }

            if i64::try_from(page_len).unwrap_or(0) < RETENTION_PROJECTS_PER_PAGE {
                break;
            }
        }
    }

    if failed_projects > 0 {
        report.partial(
            "projects",
            failed_projects,
            projects_attempted.saturating_sub(failed_projects),
            first_error,
        );
    }

    Ok(total_deleted)
}

/// Hard-deletes resolved incidents past each project's effective retention.
async fn delete_resolved_incidents(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    purge_resolved_records(deps, deadline, report, ResolvedRetentionKind::Incident).await
}

/// Hard-deletes resolved alerts past each project's effective retention.
async fn delete_resolved_alerts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    report: &CronRunReport,
) -> Result<u64, HandlerError> {
    purge_resolved_records(deps, deadline, report, ResolvedRetentionKind::Alert).await
}

/// Posts what is said of a postmortem in its incident's feed to the incident's channels in Slack
/// and Microsoft Teams too, as every other entry of a feed is.
#[derive(Debug, Clone)]
pub struct WorkerPostmortemFeedNotifier {
    deps: ExecutorDeps,
}

impl WorkerPostmortemFeedNotifier {
    /// Posts through the workspace connections of `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl PostmortemFeedNotifier for WorkerPostmortemFeedNotifier {
    async fn on_feed_created(&self, event: &PostmortemFeedCreated) -> Result<(), String> {
        let record = WorkspaceRecord::new(
            event.project_id.clone(),
            WorkspaceEventType::Incident,
            event.incident_id.clone(),
        );
        let author = EntryAuthor {
            user_id: event.user_id.clone(),
            api_key_name: None,
        };
        let message = entry_message(
            record,
            "PostmortemNote",
            event.feed_markdown.clone(),
            author,
        );
        self.deps.workspace_messaging.post_message(&message).await;
        Ok(())
    }
}

/// Settles collaborative `IncidentPostmortemDocument` records via `ou-realtime`'s
/// Yjs CRDT engine (`PgPostmortemDocumentStore::settle_due_documents`): folds
/// pending edits into compacted Yjs state, writes Markdown back to
/// `Incident.postmortemNote`, closes idle editing sessions (2m idle), records
/// `IncidentPostmortemVersion` + `IncidentFeed`, and owes whom they mentioned their
/// notifications (#14085, #14118, #14089). The note is written as every other change of
/// an incident, with its hooks, and open pages hear of it (#16836).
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
        .with_feed_notifier(Arc::new(WorkerPostmortemFeedNotifier::new(deps.clone())))
        .with_pg_service(Arc::clone(&deps.service));

    let settled = store
        .settle_due_documents(
            write_back_before,
            idle_before,
            MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
        )
        .await
        .map_err(|err| {
            HandlerError::failed_because(format!("PostmortemDocument:Settle failed: {err}"), &err)
        })?;

    if let Some(pubsub) = &deps.pubsub {
        let bus = RealtimeBus::with_pubsub(Arc::clone(pubsub));
        for (incident_id, result) in &settled {
            publish_postmortem_settle_effects(&store, &bus, incident_id, result).await;
        }
    }

    Ok(u64::try_from(settled.len()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::find_job_spec;
    use crate::execution::DeadlineReason;
    use crate::test_helpers::{seed_row, test_deps};
    use chrono::Duration as ChronoDuration;
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_db_pg::{
        DbError, HookContext, ModelHooks, OnDelete, PgHookRegistry, PgService, PgServiceConfig,
        SqlxPgExecutor,
    };
    use serde_json::json;
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    struct RecordingDeleteHook {
        hard_deleted: Arc<StdMutex<Vec<(String, Uuid)>>>,
        fail_project: Option<Uuid>,
    }

    #[async_trait]
    impl ModelHooks for RecordingDeleteHook {
        async fn on_before_delete(
            &self,
            _ctx: HookContext<'_>,
            delete_by: DeleteBy,
        ) -> Result<OnDelete, DbError> {
            if let Some(fail_pid) = self.fail_project {
                let fail_str = fail_pid.to_string();
                if delete_by
                    .query
                    .get("projectId")
                    .and_then(Value::as_str)
                    .is_some_and(|p| p == fail_str)
                {
                    return Err(DbError::Database(
                        "simulated storage cleanup hook failure".to_string(),
                    ));
                }
            }
            Ok(OnDelete::new(delete_by))
        }

        async fn on_hard_delete_success(
            &self,
            ctx: HookContext<'_>,
            _on_delete: &mut OnDelete,
            deleted_ids: &[Uuid],
        ) -> Result<(), DbError> {
            if let Ok(mut guard) = self.hard_deleted.lock() {
                for id in deleted_ids {
                    guard.push((ctx.table.table_name.to_string(), *id));
                }
            }
            Ok(())
        }
    }

    #[test]
    fn a_list_of_ids_leaves_out_what_is_none() {
        let id = Uuid::new_v4();
        assert_eq!(
            parse_uuid_array_json(Some(&json!([id.to_string(), "not-a-uuid"]))),
            vec![id]
        );
        assert!(parse_uuid_array_json(None).is_empty());
    }

    #[tokio::test]
    async fn live_resolved_retention_and_jobs_whose_time_is_up(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let deps = test_deps(pool.clone());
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
        // kept alive because it also has a recent incident) plus an empty old resolved episode
        // (deleted!).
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

        let report = CronRunReport::default();
        let del_inc = delete_resolved_incidents(&deps, &deadline, &report).await?;
        assert!(
            del_inc >= 2,
            "expected old incident + old resolved episode deleted, got {del_inc}"
        );
        let del_alrt = delete_resolved_alerts(&deps, &deadline, &report).await?;
        assert!(del_alrt >= 1);
        assert!(!report.has_failed());

        // The episode that holds another incident stays, with that one.
        let held: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT m."incidentId" FROM "IncidentEpisodeMember" m
               JOIN "IncidentEpisode" e ON e."_id" = m."incidentEpisodeId"
               WHERE e."_id" = $1"#,
        )
        .bind(open_ep)
        .fetch_all(&pool)
        .await?;
        assert_eq!(held, [recent_inc]);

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
        let empty_report = CronRunReport::default();
        assert_eq!(
            delete_resolved_incidents(&deps, &deadline, &empty_report).await?,
            0
        );
        assert_eq!(
            delete_resolved_alerts(&deps, &deadline, &empty_report).await?,
            0
        );

        // PostmortemDocument:Settle (empty run) + expired deadline guards across all jobs
        let settle_spec =
            find_job_spec("PostmortemDocument:Settle", false).ok_or("settle spec missing")?;
        let c = WorkerJobContext::new(settle_spec.name, settle_spec.queue, json!({}), deadline);
        let exec = IncidentsExecutor::new(deps.clone());
        assert_eq!(exec.execute(settle_spec, &c).await?.records_processed, 0);

        let expired = JobDeadline::none();
        expired.end(DeadlineReason::Timeout("expired".into()));
        assert_eq!(
            delete_resolved_incidents(&deps, &expired, &empty_report).await?,
            0
        );
        assert_eq!(
            delete_resolved_alerts(&deps, &expired, &empty_report).await?,
            0
        );
        assert_eq!(settle_postmortem_documents(&deps, &expired).await?, 0);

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

    #[tokio::test]
    async fn resolved_retention_runs_pg_service_hooks_and_reports_partial_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let old_at = now - ChronoDuration::days(30);

        // Two projects: project_a succeeds (exercising hooks),
        // project_b fails inside on_before_delete (exercising partial failure reporting).
        let project_a = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "Project",
                json!({
                    "name": "RetentionHooksA",
                    "incidentRetentionInDays": 7,
                    "alertRetentionInDays": 7,
                    "keepIncidentsWithCompletedPostmortem": false
                }),
            )
            .await?,
        )?;
        let project_b = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "Project",
                json!({
                    "name": "RetentionHooksB",
                    "incidentRetentionInDays": 7,
                    "alertRetentionInDays": 7,
                    "keepIncidentsWithCompletedPostmortem": false
                }),
            )
            .await?,
        )?;

        let pa = project_a.to_string();
        let pb = project_b.to_string();

        // Seed Project A: Incident + IncidentEpisode (deleted) + surviving IncidentEpisode
        // plus Alert + AlertEpisode (deleted) + surviving AlertEpisode.
        let a_inc_sev = seed_row(
            &pool,
            &pa,
            "IncidentSeverity",
            json!({ "name": "Sev1", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let a_inc_res = seed_row(
            &pool,
            &pa,
            "IncidentState",
            json!({ "name": "Resolved", "color": "#10b981", "order": 2, "isResolvedState": true }),
        )
        .await?;
        let a_inc_open = seed_row(
            &pool,
            &pa,
            "IncidentState",
            json!({ "name": "Open", "color": "#f59e0b", "order": 1, "isResolvedState": false }),
        )
        .await?;
        let a_old_inc = Uuid::parse_str(
            &seed_row(
                &pool,
                &pa,
                "Incident",
                json!({
                    "title": "Old Inc A",
                    "incidentNumber": 1,
                    "incidentSeverityId": a_inc_sev,
                    "currentIncidentStateId": a_inc_res,
                    "createdAt": old_at,
                    "updatedAt": old_at
                }),
            )
            .await?,
        )?;
        let a_open_inc = Uuid::parse_str(
            &seed_row(
                &pool,
                &pa,
                "Incident",
                json!({
                    "title": "Open Inc A",
                    "incidentNumber": 2,
                    "incidentSeverityId": a_inc_sev,
                    "currentIncidentStateId": a_inc_open
                }),
            )
            .await?,
        )?;
        let a_surviving_ep = Uuid::parse_str(
            &seed_row(
                &pool,
                &pa,
                "IncidentEpisode",
                json!({
                    "title": "Outage (2 incidents)",
                    "episodeNumber": 1,
                    "incidentSeverityId": a_inc_sev,
                    "currentIncidentStateId": a_inc_open,
                    "resolvedAt": old_at,
                    "incidentCount": 2
                }),
            )
            .await?,
        )?;
        seed_row(
            &pool,
            &pa,
            "IncidentEpisodeMember",
            json!({
                "incidentEpisodeId": a_surviving_ep,
                "incidentId": a_old_inc,
                "addedBy": "manual",
                "isFirstMembership": true,
                "isOwnerNotifiedOfIncidentAdded": true
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pa,
            "IncidentEpisodeMember",
            json!({
                "incidentEpisodeId": a_surviving_ep,
                "incidentId": a_open_inc,
                "addedBy": "manual",
                "isFirstMembership": false,
                "isOwnerNotifiedOfIncidentAdded": true
            }),
        )
        .await?;
        let a_old_ep = Uuid::parse_str(
            &seed_row(
                &pool,
                &pa,
                "IncidentEpisode",
                json!({
                    "title": "Old Resolved Ep A",
                    "episodeNumber": 2,
                    "incidentSeverityId": a_inc_sev,
                    "currentIncidentStateId": a_inc_res,
                    "resolvedAt": old_at,
                    "createdAt": old_at,
                    "updatedAt": old_at
                }),
            )
            .await?,
        )?;
        seed_row(
            &pool,
            &pa,
            "IncidentStateTimeline",
            json!({
                "incidentId": a_old_inc,
                "incidentStateId": a_inc_res,
                "startsAt": old_at,
                "createdAt": old_at
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pa,
            "IncidentEpisodeStateTimeline",
            json!({
                "incidentEpisodeId": a_old_ep,
                "incidentStateId": a_inc_res,
                "startsAt": old_at,
                "createdAt": old_at
            }),
        )
        .await?;

        // Alert + AlertEpisode for Project A
        let a_alrt_sev = seed_row(
            &pool,
            &pa,
            "AlertSeverity",
            json!({ "name": "High", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let a_alrt_res = seed_row(
            &pool,
            &pa,
            "AlertState",
            json!({ "name": "Resolved", "color": "#10b981", "order": 2, "isResolvedState": true }),
        )
        .await?;
        let a_alrt_open = seed_row(
            &pool,
            &pa,
            "AlertState",
            json!({ "name": "Open", "color": "#f59e0b", "order": 1, "isResolvedState": false }),
        )
        .await?;
        let a_old_alert = Uuid::parse_str(
            &seed_row(
                &pool,
                &pa,
                "Alert",
                json!({
                    "title": "Old Alert A",
                    "alertNumber": 1,
                    "alertSeverityId": a_alrt_sev,
                    "currentAlertStateId": a_alrt_res,
                    "createdAt": old_at,
                    "updatedAt": old_at
                }),
            )
            .await?,
        )?;
        let a_open_alert = Uuid::parse_str(
            &seed_row(
                &pool,
                &pa,
                "Alert",
                json!({
                    "title": "Open Alert A",
                    "alertNumber": 2,
                    "alertSeverityId": a_alrt_sev,
                    "currentAlertStateId": a_alrt_open
                }),
            )
            .await?,
        )?;
        let a_surviving_alrt_ep = Uuid::parse_str(
            &seed_row(
                &pool,
                &pa,
                "AlertEpisode",
                json!({
                    "title": "Alerts (2)",
                    "episodeNumber": 1,
                    "alertSeverityId": a_alrt_sev,
                    "currentAlertStateId": a_alrt_open,
                    "resolvedAt": old_at,
                    "alertCount": 2
                }),
            )
            .await?,
        )?;
        seed_row(
            &pool,
            &pa,
            "AlertEpisodeMember",
            json!({
                "alertEpisodeId": a_surviving_alrt_ep,
                "alertId": a_old_alert,
                "addedBy": "manual",
                "isFirstMembership": true,
                "isOwnerNotifiedOfAlertAdded": true
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pa,
            "AlertEpisodeMember",
            json!({
                "alertEpisodeId": a_surviving_alrt_ep,
                "alertId": a_open_alert,
                "addedBy": "manual",
                "isFirstMembership": false,
                "isOwnerNotifiedOfAlertAdded": true
            }),
        )
        .await?;
        let a_old_alrt_ep = Uuid::parse_str(
            &seed_row(
                &pool,
                &pa,
                "AlertEpisode",
                json!({
                    "title": "Old Resolved Alert Ep A",
                    "episodeNumber": 2,
                    "alertSeverityId": a_alrt_sev,
                    "currentAlertStateId": a_alrt_res,
                    "resolvedAt": old_at,
                    "createdAt": old_at,
                    "updatedAt": old_at
                }),
            )
            .await?,
        )?;
        seed_row(
            &pool,
            &pa,
            "AlertStateTimeline",
            json!({
                "alertId": a_old_alert,
                "alertStateId": a_alrt_res,
                "startsAt": old_at,
                "createdAt": old_at
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pa,
            "AlertEpisodeStateTimeline",
            json!({
                "alertEpisodeId": a_old_alrt_ep,
                "alertStateId": a_alrt_res,
                "startsAt": old_at,
                "createdAt": old_at
            }),
        )
        .await?;

        // Seed Project B: an old resolved incident & alert whose delete hook will fail.
        let b_inc_sev = seed_row(
            &pool,
            &pb,
            "IncidentSeverity",
            json!({ "name": "Sev1", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let b_inc_res = seed_row(
            &pool,
            &pb,
            "IncidentState",
            json!({ "name": "Resolved", "color": "#10b981", "order": 2, "isResolvedState": true }),
        )
        .await?;
        let b_old_inc = seed_row(
            &pool,
            &pb,
            "Incident",
            json!({
                "title": "Old Inc B",
                "incidentNumber": 1,
                "incidentSeverityId": b_inc_sev,
                "currentIncidentStateId": b_inc_res,
                "createdAt": old_at,
                "updatedAt": old_at
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pb,
            "IncidentStateTimeline",
            json!({
                "incidentId": b_old_inc,
                "incidentStateId": b_inc_res,
                "startsAt": old_at,
                "createdAt": old_at
            }),
        )
        .await?;

        let b_alrt_sev = seed_row(
            &pool,
            &pb,
            "AlertSeverity",
            json!({ "name": "High", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let b_alrt_res = seed_row(
            &pool,
            &pb,
            "AlertState",
            json!({ "name": "Resolved", "color": "#10b981", "order": 2, "isResolvedState": true }),
        )
        .await?;
        let b_old_alert = seed_row(
            &pool,
            &pb,
            "Alert",
            json!({
                "title": "Old Alert B",
                "alertNumber": 1,
                "alertSeverityId": b_alrt_sev,
                "currentAlertStateId": b_alrt_res,
                "createdAt": old_at,
                "updatedAt": old_at
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pb,
            "AlertStateTimeline",
            json!({
                "alertId": b_old_alert,
                "alertStateId": b_alrt_res,
                "startsAt": old_at,
                "createdAt": old_at
            }),
        )
        .await?;

        // Wire PgService with RecordingDeleteHook on all 4 retention tables.
        let hard_deleted = Arc::new(StdMutex::new(Vec::<(String, Uuid)>::new()));
        let mut hooks = PgHookRegistry::new();
        for table in ["Incident", "IncidentEpisode", "Alert", "AlertEpisode"] {
            hooks.register(
                table,
                Arc::new(RecordingDeleteHook {
                    hard_deleted: Arc::clone(&hard_deleted),
                    fail_project: Some(project_b),
                }),
            )?;
        }
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(pool.clone(), service, cache);
        let exec = IncidentsExecutor::new(deps);

        // Execute Incident:DeleteResolvedIncidents via IncidentsExecutor::execute
        let inc_spec = find_job_spec("Incident:DeleteResolvedIncidents", false)
            .ok_or("missing incident retention spec")?;
        let inc_ctx = WorkerJobContext::new(
            inc_spec.name,
            inc_spec.queue,
            json!({}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        let inc_res = exec.execute(inc_spec, &inc_ctx).await?;
        assert_eq!(inc_res.records_processed, 2);
        assert!(
            inc_ctx.report.has_failed(),
            "partial project failure must mark CronRunReport failed"
        );
        let inc_failure = inc_ctx
            .report
            .into_failure()
            .ok_or("expected incident partial failure report")?;
        assert!(
            inc_failure.message.contains("1 of 2 projects failed")
                && inc_failure
                    .message
                    .contains("simulated storage cleanup hook failure"),
            "unexpected partial failure message: {}",
            inc_failure.message
        );

        // Execute Alert:DeleteResolvedAlerts via IncidentsExecutor::execute
        let alrt_spec = find_job_spec("Alert:DeleteResolvedAlerts", false)
            .ok_or("missing alert retention spec")?;
        let alrt_ctx = WorkerJobContext::new(
            alrt_spec.name,
            alrt_spec.queue,
            json!({}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        let alrt_res = exec.execute(alrt_spec, &alrt_ctx).await?;
        assert_eq!(alrt_res.records_processed, 2);
        assert!(
            alrt_ctx.report.has_failed(),
            "partial alert project failure must mark CronRunReport failed"
        );
        let alrt_failure = alrt_ctx
            .report
            .into_failure()
            .ok_or("expected alert partial failure report")?;
        assert!(
            alrt_failure.message.contains("1 of 2 projects failed"),
            "unexpected alert partial failure message: {}",
            alrt_failure.message
        );

        // Verify PgService::hard_delete_by fired on_hard_delete_success for all 4 tables!
        let recorded = hard_deleted
            .lock()
            .map_err(|_| "hard_deleted lock poisoned")?
            .clone();
        assert!(recorded.contains(&("Incident".to_string(), a_old_inc)));
        assert!(recorded.contains(&("IncidentEpisode".to_string(), a_old_ep)));
        assert!(recorded.contains(&("Alert".to_string(), a_old_alert)));
        assert!(recorded.contains(&("AlertEpisode".to_string(), a_old_alrt_ep)));

        // The episodes that hold a record that is not due stay, with that one.
        let held: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT e."_id", m."incidentId" FROM "IncidentEpisode" e
               JOIN "IncidentEpisodeMember" m ON m."incidentEpisodeId" = e."_id"
               UNION ALL
               SELECT e."_id", m."alertId" FROM "AlertEpisode" e
               JOIN "AlertEpisodeMember" m ON m."alertEpisodeId" = e."_id""#,
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            held,
            [
                (a_surviving_ep, a_open_inc),
                (a_surviving_alrt_ep, a_open_alert)
            ]
        );

        // Project B's records were NOT deleted because its hook failed.
        let b_inc_exists: bool =
            sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "Incident" WHERE "_id" = $1)"#)
                .bind(Uuid::parse_str(&b_old_inc)?)
                .fetch_one(&pool)
                .await?;
        assert!(b_inc_exists);

        Ok(())
    }
}
