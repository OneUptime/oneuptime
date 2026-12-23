//! Production executors for incident, alert, episode, alert-incident rule,
//! incident SLA, and postmortem worker jobs (7 domains, 20 core jobs).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::{CronRunReport, JobDeadline};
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
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{find_table, DeleteBy, InteractionProps, PgService};
use ou_model_hooks::feed_posts::{entry_message, EntryAuthor};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::whatsapp_templates::{
    build_whatsapp_template_message, clean_whatsapp_record_number, WhatsAppTemplateId,
};
use ou_realtime::bus::{ClusterMessage, REALTIME_CLUSTER_CHANNEL};
use ou_realtime::postmortem::{
    PgPostmortemDocumentStore, PostmortemDocumentStore, PostmortemFeedCreated,
    PostmortemFeedNotifier, PostmortemMentionDispatch, PostmortemMentionNotifier,
    PostmortemSettleResult, MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
    POSTMORTEM_EDITING_SESSION_IDLE_MS, POSTMORTEM_WRITE_BACK_MAX_WAIT_MS,
};
use ou_realtime::rooms::{ModelEventType, PostmortemDocumentEvent, PostmortemDocumentEventKind};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

const RETENTION_BATCH_SIZE: i64 = 100;
const MAX_RETENTION_BATCHES_PER_PROJECT: usize = 50;
const RETENTION_PROJECTS_PER_PAGE: i64 = 100;
const RETENTION_TIME_BUDGET: StdDuration = StdDuration::from_secs(10 * 60);
const RETENTION_CURSOR_TTL: StdDuration = StdDuration::from_secs(30 * 24 * 60 * 60);
const EPISODE_TITLE_MAX_LENGTH: usize = 500;
const MAX_EPISODE_TEXT_SYNC_ATTEMPTS: usize = 10;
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
    service: &PgService,
    table_name: &str,
    project_id: Uuid,
    state_col: &str,
    resolved_states: &[Uuid],
    ids: &[Uuid],
) -> Result<u64, String> {
    let table =
        find_table(table_name).ok_or_else(|| format!("{table_name} is no table of the schema"))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(
        "_id".to_string(),
        json!({
            "_type": "Includes",
            "value": ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        }),
    );
    query.insert(
        state_col.to_string(),
        json!({
            "_type": "Includes",
            "value": resolved_states.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        }),
    );
    let mut delete_by = DeleteBy::new(query, InteractionProps::root());
    delete_by.limit = u32::try_from(ids.len()).unwrap_or(100);
    service
        .hard_delete_by(table, delete_by)
        .await
        .map_err(|err| err.to_string())
}

fn count_placeholder(kind: ResolvedRetentionKind) -> &'static str {
    match kind {
        ResolvedRetentionKind::Incident => "{{incidentCount}}",
        ResolvedRetentionKind::Alert => "{{alertCount}}",
    }
}

/// Clears every `{{...}}` placeholder while leaving unclosed `{{` sequences untouched,
/// matching Node `clearPlaceholders`.
fn clear_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let run = after.find('}').unwrap_or(after.len());
        let tail = &after[run..];
        if run > 0 && tail.starts_with("}}") {
            rest = &tail[2..];
        } else {
            out.push_str(&rest[start..start + 2 + run]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// Truncates `text` to at most `EPISODE_TITLE_MAX_LENGTH` UTF-16 code units, matching
/// Node `fitEpisodeTitle`.
fn fit_episode_title(text: &str) -> String {
    let mut units = 0usize;
    let mut out = String::new();
    for ch in text.chars() {
        units += ch.len_utf16();
        if units > EPISODE_TITLE_MAX_LENGTH {
            break;
        }
        out.push(ch);
    }
    out
}

fn render_episode_texts_for_count(
    kind: ResolvedRetentionKind,
    count: i32,
    title_template: Option<&str>,
    description_template: Option<&str>,
) -> (Option<String>, Option<String>) {
    let placeholder = count_placeholder(kind);
    let count_str = count.to_string();

    let rendered_title = title_template.filter(|t| !t.is_empty()).map(|tpl| {
        let rendered = clear_placeholders(&tpl.replace(placeholder, &count_str));
        let non_empty = if rendered.is_empty() {
            "Untitled Episode".to_string()
        } else {
            rendered
        };
        fit_episode_title(&non_empty)
    });

    let rendered_desc = description_template
        .filter(|t| !t.is_empty())
        .map(|tpl| clear_placeholders(&tpl.replace(placeholder, &count_str)));

    (rendered_title, rendered_desc)
}

struct EpisodeTextRow {
    id: Uuid,
    count: i32,
    title: Option<String>,
    description: Option<String>,
    title_template: Option<String>,
    description_template: Option<String>,
}

async fn read_episode_text_row(
    ctx: &ProjectRetentionCtx<'_>,
    episode_id: Uuid,
) -> Result<Option<EpisodeTextRow>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "_id",
                  "{episode_count_col}" AS member_count,
                  "title",
                  "description",
                  "titleTemplate",
                  "descriptionTemplate"
           FROM "{episode_table}"
           WHERE "_id" = $1
             AND "projectId" = $2
             AND "deletedAt" IS NULL"#,
        episode_table = ctx.tables.episode_table,
        episode_count_col = ctx.tables.episode_count_col,
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(episode_id)
        .bind(ctx.project_id)
        .fetch_optional(&ctx.deps.pool)
        .await?;
    row.map(|r| {
        Ok(EpisodeTextRow {
            id: r.try_get("_id")?,
            count: r.try_get("member_count")?,
            title: r.try_get("title").ok().flatten(),
            description: r.try_get("description").ok().flatten(),
            title_template: r.try_get("titleTemplate").ok().flatten(),
            description_template: r.try_get("descriptionTemplate").ok().flatten(),
        })
    })
    .transpose()
}

async fn sync_single_episode_texts(
    ctx: &ProjectRetentionCtx<'_>,
    initial: EpisodeTextRow,
) -> Result<(), String> {
    let episode_id = initial.id;
    let mut current = Some(initial);
    let cas_sql = format!(
        r#"UPDATE "{episode_table}"
           SET "title" = CASE WHEN $6 THEN $7 ELSE "title" END,
               "description" = CASE WHEN $8 THEN $9 ELSE "description" END,
               "updatedAt" = NOW()
           WHERE "_id" = $1
             AND "projectId" = $2
             AND "deletedAt" IS NULL
             AND "{episode_count_col}" = $3
             AND (NOT $6 OR "titleTemplate" IS NOT DISTINCT FROM $4)
             AND (NOT $8 OR "descriptionTemplate" IS NOT DISTINCT FROM $5)"#,
        episode_table = ctx.tables.episode_table,
        episode_count_col = ctx.tables.episode_count_col,
    );

    for _attempt in 0..MAX_EPISODE_TEXT_SYNC_ATTEMPTS {
        let ep = match current.take() {
            Some(row) => row,
            None => match read_episode_text_row(ctx, episode_id).await {
                Ok(Some(row)) => row,
                Ok(None) => return Ok(()),
                Err(err) => return Err(err.to_string()),
            },
        };

        let (rendered_title, rendered_desc) = render_episode_texts_for_count(
            ctx.kind,
            ep.count,
            ep.title_template.as_deref(),
            ep.description_template.as_deref(),
        );
        let update_title = rendered_title
            .as_deref()
            .is_some_and(|next| ep.title.as_deref() != Some(next));
        let update_desc = rendered_desc
            .as_deref()
            .is_some_and(|next| ep.description.as_deref() != Some(next));

        if !update_title && !update_desc {
            return Ok(());
        }

        let res = sqlx::query(sqlx::AssertSqlSafe(cas_sql.as_str()))
            .bind(episode_id)
            .bind(ctx.project_id)
            .bind(ep.count)
            .bind(ep.title_template.as_deref())
            .bind(ep.description_template.as_deref())
            .bind(update_title)
            .bind(rendered_title.as_deref())
            .bind(update_desc)
            .bind(rendered_desc.as_deref())
            .execute(&ctx.deps.pool)
            .await
            .map_err(|err| err.to_string())?;
        if res.rows_affected() > 0 {
            return Ok(());
        }
    }

    tracing::warn!(
        project_id = %ctx.project_id,
        table = ctx.tables.episode_table,
        episode_id = %episode_id,
        "Surviving episode templated texts could not be refreshed after repeated concurrent updates"
    );
    Ok(())
}

async fn sync_surviving_episode_texts(
    ctx: &ProjectRetentionCtx<'_>,
    surviving_ep_ids: &[Uuid],
) -> Result<(), String> {
    let sql = format!(
        r#"SELECT "_id",
                  "{episode_count_col}" AS member_count,
                  "title",
                  "description",
                  "titleTemplate",
                  "descriptionTemplate"
           FROM "{episode_table}"
           WHERE "_id" = ANY($1::uuid[])
             AND "projectId" = $2
             AND "deletedAt" IS NULL
             AND (COALESCE("titleTemplate", '') <> '' OR COALESCE("descriptionTemplate", '') <> '')"#,
        episode_table = ctx.tables.episode_table,
        episode_count_col = ctx.tables.episode_count_col,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(surviving_ep_ids)
        .bind(ctx.project_id)
        .fetch_all(&ctx.deps.pool)
        .await
        .map_err(|err| err.to_string())?;

    let mut first_error: Option<String> = None;
    for row in rows {
        let ep = EpisodeTextRow {
            id: row.try_get("_id").map_err(|err| err.to_string())?,
            count: row.try_get("member_count").map_err(|err| err.to_string())?,
            title: row.try_get("title").ok().flatten(),
            description: row.try_get("description").ok().flatten(),
            title_template: row.try_get("titleTemplate").ok().flatten(),
            description_template: row.try_get("descriptionTemplate").ok().flatten(),
        };
        if let Err(err) = sync_single_episode_texts(ctx, ep).await {
            tracing::error!(
                project_id = %ctx.project_id,
                table = ctx.tables.episode_table,
                error = %err,
                "Resolved record retention failed to refresh surviving episode templated texts"
            );
            if first_error.is_none() {
                first_error = Some(err);
            }
        }
    }

    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

async fn purge_project_resolved_record_batches(
    ctx: &ProjectRetentionCtx<'_>,
    kept_pm_ids: &[Uuid],
) -> (u64, HashSet<Uuid>, Option<String>) {
    let mut deleted_total = 0u64;
    let mut touched_episode_ids: HashSet<Uuid> = HashSet::new();
    let mut first_error: Option<String> = None;
    let extra_filter = match ctx.kind {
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
        if batch > 0 && (ctx.is_out_of_time)() {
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
            record_table = ctx.tables.record_table,
            state_col = ctx.tables.state_col,
            timeline_table = ctx.tables.timeline_table,
            timeline_record_col = ctx.tables.timeline_record_col,
            member_table = ctx.tables.member_table,
            episode_table = ctx.tables.episode_table,
            member_episode_col = ctx.tables.member_episode_col,
            member_record_col = ctx.tables.member_record_col,
        );

        let due_ids_res: Result<Vec<Uuid>, sqlx::Error> =
            if ctx.kind == ResolvedRetentionKind::Incident && !kept_pm_ids.is_empty() {
                sqlx::query_scalar(sqlx::AssertSqlSafe(select_sql.as_str()))
                    .bind(ctx.project_id)
                    .bind(ctx.resolved_states)
                    .bind(ctx.cutoff)
                    .bind(RETENTION_BATCH_SIZE)
                    .bind(kept_pm_ids)
                    .fetch_all(&ctx.deps.pool)
                    .await
            } else {
                sqlx::query_scalar(sqlx::AssertSqlSafe(select_sql.as_str()))
                    .bind(ctx.project_id)
                    .bind(ctx.resolved_states)
                    .bind(ctx.cutoff)
                    .bind(RETENTION_BATCH_SIZE)
                    .fetch_all(&ctx.deps.pool)
                    .await
            };

        let due_ids = match due_ids_res {
            Ok(ids) => ids,
            Err(err) => {
                tracing::error!(
                    project_id = %ctx.project_id,
                    table = ctx.tables.record_table,
                    error = %err,
                    "Resolved record retention select failed; skipping remaining batches for project"
                );
                if first_error.is_none() {
                    first_error = Some(err.to_string());
                }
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
            member_episode_col = ctx.tables.member_episode_col,
            member_table = ctx.tables.member_table,
            member_record_col = ctx.tables.member_record_col,
        );
        match sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(ep_of_records_sql.as_str()))
            .bind(&due_ids)
            .fetch_all(&ctx.deps.pool)
            .await
        {
            Ok(ep_ids) => touched_episode_ids.extend(ep_ids),
            Err(err) => {
                tracing::warn!(
                    project_id = %ctx.project_id,
                    table = ctx.tables.member_table,
                    error = %err,
                    "Resolved record retention failed to look up episodes of deleted records"
                );
                if first_error.is_none() {
                    first_error = Some(err.to_string());
                }
            }
        }

        let deleted = match hard_delete_resolved_batch(
            &ctx.deps.service,
            ctx.tables.record_table,
            ctx.project_id,
            ctx.tables.state_col,
            ctx.resolved_states,
            &due_ids,
        )
        .await
        {
            Ok(count) => count,
            Err(err) => {
                tracing::error!(
                    project_id = %ctx.project_id,
                    table = ctx.tables.record_table,
                    error = %err,
                    "Resolved record retention delete failed; skipping remaining batches for project"
                );
                if first_error.is_none() {
                    first_error = Some(err);
                }
                break;
            }
        };
        deleted_total = deleted_total.saturating_add(deleted);

        if i64::try_from(fetched_len).unwrap_or(0) < RETENTION_BATCH_SIZE || deleted == 0 {
            break;
        }
    }

    (deleted_total, touched_episode_ids, first_error)
}

async fn purge_project_resolved_episodes_and_refresh(
    ctx: &ProjectRetentionCtx<'_>,
    keep_completed: bool,
    touched_episode_ids: HashSet<Uuid>,
) -> (u64, Option<String>) {
    let mut deleted_total = 0u64;
    let mut deleted_episode_ids: HashSet<Uuid> = HashSet::new();
    let mut first_error: Option<String> = None;

    for _ in 0..MAX_RETENTION_BATCHES_PER_PROJECT {
        if (ctx.is_out_of_time)() {
            break;
        }
        let ep_pm_filter = if ctx.kind == ResolvedRetentionKind::Incident && keep_completed {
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
            episode_table = ctx.tables.episode_table,
            episode_state_col = ctx.tables.episode_state_col,
            episode_timeline_table = ctx.tables.episode_timeline_table,
            episode_timeline_col = ctx.tables.episode_timeline_col,
            member_table = ctx.tables.member_table,
            member_episode_col = ctx.tables.member_episode_col,
        );
        let ep_ids =
            match sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(ep_select_sql.as_str()))
                .bind(ctx.project_id)
                .bind(ctx.resolved_states)
                .bind(ctx.cutoff)
                .bind(RETENTION_BATCH_SIZE)
                .fetch_all(&ctx.deps.pool)
                .await
            {
                Ok(ids) => ids,
                Err(err) => {
                    tracing::error!(
                        project_id = %ctx.project_id,
                        table = ctx.tables.episode_table,
                        error = %err,
                        "Resolved episode retention select failed"
                    );
                    if first_error.is_none() {
                        first_error = Some(err.to_string());
                    }
                    break;
                }
            };
        if ep_ids.is_empty() {
            break;
        }
        let fetched_len = ep_ids.len();
        let deleted = match hard_delete_resolved_batch(
            &ctx.deps.service,
            ctx.tables.episode_table,
            ctx.project_id,
            ctx.tables.episode_state_col,
            ctx.resolved_states,
            &ep_ids,
        )
        .await
        {
            Ok(count) => count,
            Err(err) => {
                tracing::error!(
                    project_id = %ctx.project_id,
                    table = ctx.tables.episode_table,
                    error = %err,
                    "Resolved episode retention delete failed"
                );
                if first_error.is_none() {
                    first_error = Some(err);
                }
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
            episode_table = ctx.tables.episode_table,
            episode_count_col = ctx.tables.episode_count_col,
            member_table = ctx.tables.member_table,
            member_episode_col = ctx.tables.member_episode_col,
        );
        match sqlx::query(sqlx::AssertSqlSafe(refresh_sql.as_str()))
            .bind(&surviving_ep_ids)
            .bind(ctx.project_id)
            .execute(&ctx.deps.pool)
            .await
        {
            Ok(_) => {
                if let Err(err) = sync_surviving_episode_texts(ctx, &surviving_ep_ids).await {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
            Err(err) => {
                tracing::error!(
                    project_id = %ctx.project_id,
                    table = ctx.tables.episode_table,
                    count = surviving_ep_ids.len(),
                    error = %err,
                    "Resolved record retention failed to refresh surviving episode member counts"
                );
                if first_error.is_none() {
                    first_error = Some(err.to_string());
                }
            }
        }
    }

    (deleted_total, first_error)
}

/// - hard-deletes in bounded batches of 100 (up to 50 batches per project).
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

                let cutoff = now - ChronoDuration::days(effective_days);
                let project_ctx = ProjectRetentionCtx {
                    deps,
                    kind,
                    tables: &tables,
                    project_id,
                    resolved_states: &resolved_states,
                    cutoff,
                    is_out_of_time: &is_out_of_time,
                };
                let (deleted_records, touched_episode_ids, record_err) =
                    purge_project_resolved_record_batches(&project_ctx, &kept_pm_ids).await;
                total_deleted = total_deleted.saturating_add(deleted_records);

                let (deleted_episodes, episode_err) = purge_project_resolved_episodes_and_refresh(
                    &project_ctx,
                    keep_completed,
                    touched_episode_ids,
                )
                .await;
                total_deleted = total_deleted.saturating_add(deleted_episodes);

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

/// Bridges `ou-realtime`'s [`PostmortemFeedNotifier`] hook into `ou-workers`'s
/// `workspace_messaging` so idle postmortem sessions settled by workers post
/// `PostmortemNote` `IncidentFeed` updates to incident workspace channels (A5-T3-07).
#[derive(Debug, Clone)]
pub struct WorkerPostmortemFeedNotifier {
    deps: ExecutorDeps,
}

impl WorkerPostmortemFeedNotifier {
    /// Creates a postmortem feed notifier backed by `deps`.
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

async fn publish_realtime_cluster_message(deps: &ExecutorDeps, msg: &ClusterMessage) {
    let payload = json!(msg).to_string();
    if let Some(ref pubsub) = deps.pubsub {
        if let Err(err) = pubsub.publish(REALTIME_CLUSTER_CHANNEL, payload).await {
            tracing::warn!("PostmortemDocument:Settle failed to publish realtime event: {err}");
        }
        return;
    }
    if let Some(client) = deps
        .valkey
        .as_ref()
        .map(|valkey| valkey.client())
        .filter(|client| fred::interfaces::ClientLike::is_connected(*client))
    {
        let res: Result<i64, _> = fred::interfaces::ClientLike::custom(
            client,
            fred::types::CustomCommand::new_static(
                "PUBLISH",
                fred::types::ClusterHash::FirstKey,
                false,
            ),
            vec![REALTIME_CLUSTER_CHANNEL.to_string(), payload],
        )
        .await;
        if let Err(err) = res {
            tracing::warn!(
                "PostmortemDocument:Settle failed to publish realtime event on Valkey: {err}"
            );
        }
    }
}

/// Publishes Yjs merge diffs and model events produced by `settle_due_documents` onto
/// `REALTIME_CLUSTER_CHANNEL` so active collaborative sessions on every `ou-realtime` pod
/// receive the settled state (`A5-T3-07`).
async fn broadcast_postmortem_settle_effects(
    deps: &ExecutorDeps,
    settled: &[(String, PostmortemSettleResult)],
) {
    let origin = format!("worker-postmortem-settle-{}", Uuid::new_v4());
    for (incident_id, result) in settled {
        if let Some(ref tenant_id) = result.write_back.project_id {
            if let Some(ref merged_update) = result.write_back.merged_update {
                publish_realtime_cluster_message(
                    deps,
                    &ClusterMessage::PostmortemEvent {
                        origin: origin.clone(),
                        tenant_id: tenant_id.clone(),
                        incident_id: incident_id.clone(),
                        event: PostmortemDocumentEvent {
                            kind: PostmortemDocumentEventKind::Update,
                            update: merged_update.clone(),
                        },
                        exclude_socket_id: None,
                    },
                )
                .await;
            }
            if result.write_back.is_note_written {
                publish_realtime_cluster_message(
                    deps,
                    &ClusterMessage::ModelEvents {
                        origin: origin.clone(),
                        tenant_id: tenant_id.clone(),
                        model_name: "Incident".to_string(),
                        event_type: ModelEventType::Update,
                        model_ids: vec![incident_id.clone()],
                        owner_ids: HashMap::new(),
                        readers_before: None,
                    },
                )
                .await;
            }
        }
        if let (Some(ref version_id), Some(ref closed)) =
            (&result.version_id, &result.closed_session)
        {
            publish_realtime_cluster_message(
                deps,
                &ClusterMessage::ModelEvents {
                    origin: origin.clone(),
                    tenant_id: closed.project_id.clone(),
                    model_name: "IncidentPostmortemVersion".to_string(),
                    event_type: ModelEventType::Create,
                    model_ids: vec![version_id.clone()],
                    owner_ids: HashMap::new(),
                    readers_before: None,
                },
            )
            .await;
        }
        if let (Some(ref feed_id), Some(ref closed)) = (&result.feed_id, &result.closed_session) {
            publish_realtime_cluster_message(
                deps,
                &ClusterMessage::ModelEvents {
                    origin: origin.clone(),
                    tenant_id: closed.project_id.clone(),
                    model_name: "IncidentFeed".to_string(),
                    event_type: ModelEventType::Create,
                    model_ids: vec![feed_id.clone()],
                    owner_ids: HashMap::new(),
                    readers_before: None,
                },
            )
            .await;
        }
    }
}

/// Settles collaborative `IncidentPostmortemDocument` records via `ou-realtime`'s
/// Yjs CRDT engine (`PgPostmortemDocumentStore::settle_due_documents`): folds
/// pending edits into compacted Yjs state, writes Markdown back to
/// `Incident.postmortemNote`, closes idle editing sessions (2m idle), records
/// `IncidentPostmortemVersion` + `IncidentFeed`, dispatches author-attributed
/// mention notifications, and broadcasts settled diffs & model events to
/// `ou-realtime` replicas (#14085, #14118, #14089, A5-T3-07).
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
        .with_mention_notifier(Arc::new(WorkerPostmortemMentionNotifier::new(deps.clone())))
        .with_feed_notifier(Arc::new(WorkerPostmortemFeedNotifier::new(deps.clone())));

    let settled = store
        .settle_due_documents(
            write_back_before,
            idle_before,
            MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
        )
        .await
        .map_err(|err| HandlerError::Failed(format!("PostmortemDocument:Settle failed: {err}")))?;

    broadcast_postmortem_settle_effects(deps, &settled).await;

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
    use ou_cache::{CacheBackend, LocalCacheBackend, PubSubBackend};
    use ou_db_pg::{
        DbError, HookContext, ModelHooks, OnDelete, PgHookRegistry, PgServiceConfig, SqlxPgExecutor,
    };
    use ou_realtime::collaborative_document::{create_ydoc_from_markdown, encode_ydoc_state};
    use ou_realtime::postmortem::{ClosedPostmortemEditingSession, PostmortemWriteBack};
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
    fn clip_excerpt_and_uuid_array_helpers_handle_edge_cases() {
        assert_eq!(clip_excerpt("  hello   world  ", 20), "hello world");
        assert_eq!(clip_excerpt("one two three four", 7), "one two...");
        let id = Uuid::new_v4();
        assert_eq!(
            parse_uuid_array_json(Some(&json!([id.to_string(), "not-a-uuid"]))),
            vec![id]
        );
        assert!(parse_uuid_array_json(None).is_empty());

        // Episode template rendering matches Node's clearPlaceholders + fitEpisodeTitle.
        assert_eq!(
            render_episode_texts_for_count(
                ResolvedRetentionKind::Incident,
                3,
                Some("API outage ({{incidentCount}} incidents) {{monitorName}}"),
                Some("Count={{incidentCount}} left={{unclosed"),
            ),
            (
                Some("API outage (3 incidents) ".to_string()),
                Some("Count=3 left={{unclosed".to_string()),
            )
        );
        assert_eq!(
            render_episode_texts_for_count(
                ResolvedRetentionKind::Alert,
                1,
                Some("{{monitorName}}"),
                None,
            ),
            (Some("Untitled Episode".to_string()), None)
        );
        let long_tpl = "x".repeat(600);
        let (fitted, _) = render_episode_texts_for_count(
            ResolvedRetentionKind::Incident,
            2,
            Some(&long_tpl),
            None,
        );
        assert_eq!(fitted.as_deref().map(str::len), Some(500));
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

        let report = CronRunReport::default();
        let del_inc = delete_resolved_incidents(&deps, &deadline, &report).await?;
        assert!(
            del_inc >= 2,
            "expected old incident + old resolved episode deleted, got {del_inc}"
        );
        let del_alrt = delete_resolved_alerts(&deps, &deadline, &report).await?;
        assert!(del_alrt >= 1);
        assert!(!report.has_failed());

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

    #[tokio::test]
    async fn resolved_retention_runs_pg_service_hooks_refreshes_episode_templates_and_reports_partial_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let old_at = now - ChronoDuration::days(30);

        // Two projects: project_a succeeds (exercising hooks + surviving episode template sync),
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

        // Seed Project A: Incident + IncidentEpisode (deleted) + surviving IncidentEpisode with templates
        // plus Alert + AlertEpisode (deleted) + surviving AlertEpisode with templates.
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
                    "description": "Tracking 2 active incidents",
                    "titleTemplate": "Outage ({{incidentCount}} incidents){{monitorName}}",
                    "descriptionTemplate": "Tracking {{incidentCount}} active incidents",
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
                    "description": "2 alerts open",
                    "titleTemplate": "Alerts ({{alertCount}})",
                    "descriptionTemplate": "{{alertCount}} alerts open",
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

        // Verify surviving IncidentEpisode & AlertEpisode counts AND templated texts were updated!
        let (ep_count, ep_title, ep_desc): (i32, String, Option<String>) = sqlx::query_as(
            r#"SELECT "incidentCount", "title", "description" FROM "IncidentEpisode" WHERE "_id" = $1"#,
        )
        .bind(a_surviving_ep)
        .fetch_one(&pool)
        .await?;
        assert_eq!(ep_count, 1);
        assert_eq!(ep_title, "Outage (1 incidents)");
        assert_eq!(ep_desc.as_deref(), Some("Tracking 1 active incidents"));

        let (aep_count, aep_title, aep_desc): (i32, String, Option<String>) = sqlx::query_as(
            r#"SELECT "alertCount", "title", "description" FROM "AlertEpisode" WHERE "_id" = $1"#,
        )
        .bind(a_surviving_alrt_ep)
        .fetch_one(&pool)
        .await?;
        assert_eq!(aep_count, 1);
        assert_eq!(aep_title, "Alerts (1)");
        assert_eq!(aep_desc.as_deref(), Some("1 alerts open"));

        // Project B's records were NOT deleted because its hook failed.
        let b_inc_exists: bool =
            sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "Incident" WHERE "_id" = $1)"#)
                .bind(Uuid::parse_str(&b_old_inc)?)
                .fetch_one(&pool)
                .await?;
        assert!(b_inc_exists);

        Ok(())
    }

    /// Regression test for A5-T3-07 (`ou-workers` part):
    /// `settle_postmortem_documents` broadcasts settled Yjs updates & model events
    /// (`Incident`, `IncidentPostmortemVersion`, `IncidentFeed`) on `REALTIME_CLUSTER_CHANNEL`
    /// via `deps.pubsub`, and wires `WorkerPostmortemFeedNotifier` so `IncidentFeed` recording
    /// & post-create notification work cleanly.
    #[tokio::test]
    async fn live_audit5_postmortem_settle_broadcasts_realtime_cluster_events_and_records_feed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let pubsub = Arc::new(LocalCacheBackend::new(1024));
        let mut cluster_rx = pubsub.subscribe(REALTIME_CLUSTER_CHANNEL).await?;
        let deps = test_deps(pool.clone()).with_pubsub(Arc::clone(&pubsub) as Arc<dyn PubSubBackend>);

        let proj_id = Uuid::new_v4();
        let pid_str = proj_id.to_string();
        let user_id = Uuid::new_v4();
        let inc_id = Uuid::new_v4();
        let state_id = Uuid::new_v4();
        let sev_id = Uuid::new_v4();

        seed_row(&pool, &pid_str, "Project", json!({ "_id": proj_id, "name": "PM-A5" })).await?;
        seed_row(&pool, &pid_str, "User", json!({ "_id": user_id, "email": "pm@a5.test", "name": "PM Author" })).await?;
        seed_row(&pool, &pid_str, "IncidentState", json!({ "_id": state_id, "name": "Investigating", "color": "#ff0000", "order": 1, "isCreatedState": true })).await?;
        seed_row(&pool, &pid_str, "IncidentSeverity", json!({ "_id": sev_id, "name": "Sev1", "color": "#ff0000", "order": 1 })).await?;
        seed_row(
            &pool,
            &pid_str,
            "Incident",
            json!({
                "_id": inc_id,
                "title": "Postmortem Settle Test",
                "incidentNumber": 99,
                "incidentNumberWithPrefix": "INC-99",
                "currentIncidentStateId": state_id,
                "incidentSeverityId": sev_id,
                "postmortemNote": "Initial draft"
            }),
        )
        .await?;

        // Open collaborative postmortem document and append a real Yjs edit, then backdate
        // timestamps so `settle_postmortem_documents` folds write-back AND closes the idle session.
        let store = PgPostmortemDocumentStore::new(pool.clone());
        let _opened = store
            .open_document(&pid_str, &inc_id.to_string(), &[])
            .await
            .map_err(|e| format!("open failed: {e:?}"))?;
        let new_doc = create_ydoc_from_markdown("Final root cause analysis for INC-99.");
        let update_bytes = encode_ydoc_state(&new_doc);
        let changed = store
            .apply_update(
                &pid_str,
                &inc_id.to_string(),
                &update_bytes,
                Some(&user_id.to_string()),
            )
            .await
            .map_err(|e| format!("apply_update failed: {e:?}"))?;
        assert!(changed, "Yjs update must record a change");
        let stale_at = Utc::now() - ChronoDuration::minutes(10);
        sqlx::query(
            r#"UPDATE "IncidentPostmortemDocument"
               SET "lastEditedAt" = $2, "editingStartedAt" = $2, "updatedAt" = $2
               WHERE "incidentId" = $1"#,
        )
        .bind(inc_id)
        .bind(stale_at)
        .execute(&pool)
        .await?;

        let settled_count = settle_postmortem_documents(&deps, &JobDeadline::none()).await?;
        assert_eq!(settled_count, 1);

        // Verify PostgreSQL state: Incident.postmortemNote updated + IncidentFeed row recorded.
        let note: Option<String> =
            sqlx::query_scalar(r#"SELECT "postmortemNote" FROM "Incident" WHERE "_id" = $1"#)
                .bind(inc_id)
                .fetch_one(&pool)
                .await?;
        assert!(
            note.as_deref()
                .unwrap_or("")
                .contains("Final root cause analysis"),
            "unexpected postmortemNote: {note:?}"
        );
        let feed_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'PostmortemNote'"#,
        )
        .bind(inc_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(feed_count, 1, "IncidentFeed entry must be recorded on settle");

        // Drain the 3 ClusterMessage events emitted onto REALTIME_CLUSTER_CHANNEL.
        let mut received: Vec<ClusterMessage> = Vec::new();
        for _ in 0..3 {
            let raw = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                cluster_rx.recv(),
            )
            .await
            .map_err(|_| "timed out waiting for settle realtime cluster event")?
            .ok_or("realtime cluster pubsub channel closed")?;
            received.push(serde_json::from_str::<ClusterMessage>(&raw)?);
        }
        assert!(
            received.iter().any(|m| matches!(
                m,
                ClusterMessage::ModelEvents { model_name, event_type: ModelEventType::Update, model_ids, .. }
                    if model_name == "Incident" && model_ids.contains(&inc_id.to_string())
            )),
            "expected Incident Update broadcast, got {received:?}"
        );
        assert!(
            received.iter().any(|m| matches!(
                m,
                ClusterMessage::ModelEvents { model_name, event_type: ModelEventType::Create, .. }
                    if model_name == "IncidentPostmortemVersion"
            )),
            "expected IncidentPostmortemVersion Create broadcast, got {received:?}"
        );
        assert!(
            received.iter().any(|m| matches!(
                m,
                ClusterMessage::ModelEvents { model_name, event_type: ModelEventType::Create, .. }
                    if model_name == "IncidentFeed"
            )),
            "expected IncidentFeed Create broadcast, got {received:?}"
        );

        // Also verify merged_update emits ClusterMessage::PostmortemEvent (Update) on REALTIME_CLUSTER_CHANNEL.
        broadcast_postmortem_settle_effects(
            &deps,
            &[(
                inc_id.to_string(),
                PostmortemSettleResult {
                    write_back: PostmortemWriteBack {
                        project_id: Some(pid_str.clone()),
                        is_note_written: false,
                        merged_update: Some("AQID".to_string()),
                        markdown: Some("merged".to_string()),
                    },
                    closed_session: Some(ClosedPostmortemEditingSession {
                        project_id: pid_str,
                        incident_id: inc_id.to_string(),
                        markdown: "merged".to_string(),
                        markdown_before: String::new(),
                        editor_user_ids: Vec::new(),
                        last_edited_by_user_id: None,
                        started_at: None,
                        ended_at: None,
                        state: Vec::new(),
                        mentioned_user_ids_before: Vec::new(),
                        mentioned_user_ids: Vec::new(),
                        mentioned_by_user_ids: HashMap::new(),
                    }),
                    version_id: None,
                    feed_id: None,
                    mention_groups: Vec::new(),
                },
            )],
        )
        .await;
        let raw_merge = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            cluster_rx.recv(),
        )
        .await
        .map_err(|_| "timed out waiting for PostmortemEvent broadcast for merged_update")?
        .ok_or("realtime cluster pubsub channel closed before merged_update")?;
        let parsed_merge: ClusterMessage = serde_json::from_str(&raw_merge)?;
        assert!(matches!(
            parsed_merge,
            ClusterMessage::PostmortemEvent {
                incident_id,
                event: PostmortemDocumentEvent {
                    kind: PostmortemDocumentEventKind::Update,
                    update,
                },
                ..
            } if incident_id == inc_id.to_string() && update == "AQID"
        ));

        Ok(())
    }
}
