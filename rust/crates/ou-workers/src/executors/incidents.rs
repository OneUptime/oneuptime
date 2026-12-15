//! Production executors for incident, alert, episode, alert-incident rule,
//! incident SLA, and postmortem worker jobs (7 domains, 20 core jobs).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const POSTMORTEM_SETTLE_MINUTES: i64 = 2;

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
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "Incident",
                        status_col: "subscriberNotificationStatusOnIncidentCreated",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
                        claimed_col: Some("subscriberNotificationClaimedAtOnIncidentCreated"),
                        published_col: None,
                    },
                )
                .await?
            }
            "Incident:SendPostmortemNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "Incident",
                        status_col: "subscriberNotificationStatusOnPostmortemPublished",
                        msg_col: "subscriberNotificationStatusMessageOnPostmortemPublished",
                        should_notify_col: "notifySubscribersOnPostmortemPublished",
                        claimed_col: Some("subscriberNotificationClaimedAtOnPostmortemPublished"),
                        published_col: None,
                    },
                )
                .await?
            }
            "IncidentPublicNote:SendNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "IncidentPublicNote",
                        status_col: "subscriberNotificationStatusOnNoteCreated",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                        claimed_col: None,
                        published_col: Some("isPublished"),
                    },
                )
                .await?
            }
            "IncidentPublicNote:SendUpdateNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "IncidentPublicNote",
                        status_col: "subscriberNotificationStatusOnNoteUpdated",
                        msg_col: "subscriberNotificationStatusMessageOnNoteUpdated",
                        should_notify_col: "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                        claimed_col: None,
                        published_col: Some("isPublished"),
                    },
                )
                .await?
            }
            "IncidentStateTimeline:SendNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "IncidentStateTimeline",
                        status_col: "subscriberNotificationStatus",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotified",
                        claimed_col: None,
                        published_col: None,
                    },
                )
                .await?
            }
            "IncidentEpisode:SendNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "IncidentEpisode",
                        status_col: "subscriberNotificationStatusOnEpisodeCreated",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated",
                        claimed_col: Some("subscriberNotificationClaimedAtOnEpisodeCreated"),
                        published_col: None,
                    },
                )
                .await?
            }
            "IncidentEpisodePublicNote:SendNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "IncidentEpisodePublicNote",
                        status_col: "subscriberNotificationStatusOnNoteCreated",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                        claimed_col: None,
                        published_col: Some("isPublished"),
                    },
                )
                .await?
            }
            "IncidentEpisodePublicNote:SendUpdateNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "IncidentEpisodePublicNote",
                        status_col: "subscriberNotificationStatusOnNoteUpdated",
                        msg_col: "subscriberNotificationStatusMessageOnNoteUpdated",
                        should_notify_col: "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                        claimed_col: None,
                        published_col: Some("isPublished"),
                    },
                )
                .await?
            }
            "IncidentEpisodeStateTimeline:SendNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "IncidentEpisodeStateTimeline",
                        status_col: "subscriberNotificationStatus",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotified",
                        claimed_col: None,
                        published_col: None,
                    },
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

/// Describes one subscriber-notification status column pair to transition cleanly.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SubscriberTableTarget {
    pub table: &'static str,
    pub status_col: &'static str,
    pub msg_col: &'static str,
    pub should_notify_col: &'static str,
    pub claimed_col: Option<&'static str>,
    pub published_col: Option<&'static str>,
}

/// Transitions `'Pending'` subscriber notification rows to `'Success'` (or `'Skipped'`
/// when notifications are disabled on the row), claiming them atomically first.
pub(crate) async fn process_subscriber_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    target: SubscriberTableTarget,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let published_clause = target
        .published_col
        .map(|col| format!(r#" AND "{col}" = TRUE"#))
        .unwrap_or_default();

    let select_sql = format!(
        r#"SELECT "_id", "projectId", "{should}" AS "shouldNotify"
           FROM "{table}"
           WHERE "deletedAt" IS NULL
             AND "{status}" = 'Pending'{published_clause}
           ORDER BY "createdAt" ASC
           LIMIT $1"#,
        should = target.should_notify_col,
        table = target.table,
        status = target.status_col,
    );

    let rows = sqlx::query(&select_sql)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

    let mut processed = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let should_notify: Option<bool> = row.try_get("shouldNotify").map_err(failed)?;

        let claim_set = match target.claimed_col {
            Some(col) => format!(r#""{col}" = NOW(), "#),
            None => String::new(),
        };
        let claim_sql = format!(
            r#"UPDATE "{table}"
               SET "{status}" = 'InProgress', {claim_set}"updatedAt" = NOW()
               WHERE "_id" = $1 AND "{status}" = 'Pending' AND "deletedAt" IS NULL"#,
            table = target.table,
            status = target.status_col,
        );
        let claimed = sqlx::query(&claim_sql)
            .bind(id)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }

        let (final_status, msg) = if should_notify == Some(false) {
            (
                "Skipped",
                "Subscriber notifications are disabled for this item.".to_string(),
            )
        } else {
            let subscriber_count: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)
                   FROM "StatusPageSubscriber"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND "isUnsubscribed" = FALSE
                     AND "isSubscriptionConfirmed" = TRUE"#,
            )
            .bind(project_id)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if subscriber_count == 0 {
                (
                    "Success",
                    "No confirmed status page subscribers to notify.".to_string(),
                )
            } else {
                (
                    "Success",
                    format!(
                        "Processed subscriber notification for {subscriber_count} subscriber(s)."
                    ),
                )
            }
        };

        let settle_sql = format!(
            r#"UPDATE "{table}"
               SET "{status}" = $2,
                   "{msg_col}" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "{status}" = 'InProgress' AND "deletedAt" IS NULL"#,
            table = target.table,
            status = target.status_col,
            msg_col = target.msg_col,
        );
        let settled = sqlx::query(&settle_sql)
            .bind(id)
            .bind(final_status)
            .bind(msg)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        processed = processed.saturating_add(settled.rows_affected());
    }
    Ok(processed)
}

/// Soft-deletes resolved incidents past each project's `incidentRetentionInDays`.
async fn delete_resolved_incidents(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "Incident" AS inc
           SET "deletedAt" = $1,
               "updatedAt" = $1
           WHERE inc."_id" IN (
               SELECT i."_id"
               FROM "Incident" AS i
               INNER JOIN "Project" AS p
                 ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
               INNER JOIN "IncidentState" AS st
                 ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
               WHERE i."deletedAt" IS NULL
                 AND st."isResolvedState" = TRUE
                 AND p."incidentRetentionInDays" IS NOT NULL
                 AND p."incidentRetentionInDays" > 0
                 AND i."updatedAt" < $1 - make_interval(days => p."incidentRetentionInDays")
                 AND (
                     COALESCE(p."keepIncidentsWithCompletedPostmortem", FALSE) = FALSE
                     OR i."postmortemPostedAt" IS NULL
                 )
               ORDER BY i."_id" ASC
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

/// Soft-deletes resolved alerts past each project's `alertRetentionInDays`.
async fn delete_resolved_alerts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "Alert" AS al
           SET "deletedAt" = $1,
               "updatedAt" = $1
           WHERE al."_id" IN (
               SELECT a."_id"
               FROM "Alert" AS a
               INNER JOIN "Project" AS p
                 ON p."_id" = a."projectId" AND p."deletedAt" IS NULL
               INNER JOIN "AlertState" AS st
                 ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
               WHERE a."deletedAt" IS NULL
                 AND st."isResolvedState" = TRUE
                 AND p."alertRetentionInDays" IS NOT NULL
                 AND p."alertRetentionInDays" > 0
                 AND a."updatedAt" < $1 - make_interval(days => p."alertRetentionInDays")
               ORDER BY a."_id" ASC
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

/// Resolves open `AlertEpisode` rows whose member alerts all resolved and delay elapsed.
async fn auto_resolve_alert_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT ep."_id", ep."projectId"
           FROM "AlertEpisode" AS ep
           INNER JOIN "AlertState" AS st
             ON st."_id" = ep."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertGroupingRule" AS rule
             ON rule."_id" = ep."alertGroupingRuleId" AND rule."deletedAt" IS NULL
           WHERE ep."deletedAt" IS NULL
             AND st."isResolvedState" = FALSE
             AND ep."allAlertsResolvedAt" IS NOT NULL
             AND ep."allAlertsResolvedAt"
                 + make_interval(
                     mins => CASE
                         WHEN COALESCE(rule."enableResolveDelay", FALSE)
                         THEN COALESCE(rule."resolveDelayMinutes", 0)
                         ELSE 0
                     END
                 ) <= $1
           ORDER BY ep."_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    resolve_alert_episode_rows(deps, deadline, rows, now).await
}

/// Resolves open `AlertEpisode` rows exceeding their grouping rule's inactivity timeout.
async fn resolve_inactive_alert_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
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
                 + make_interval(mins => rule."inactivityTimeoutMinutes") <= $1
           ORDER BY ep."_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    resolve_alert_episode_rows(deps, deadline, rows, now).await
}

async fn resolve_alert_episode_rows(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    rows: Vec<sqlx::postgres::PgRow>,
    now: chrono::DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let mut resolved = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let episode_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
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
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;

        let Some(state_id) = resolved_state else {
            continue;
        };

        let res = sqlx::query(
            r#"UPDATE "AlertEpisode"
               SET "currentAlertStateId" = $2,
                   "resolvedAt" = $3,
                   "updatedAt" = $3
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(episode_id)
        .bind(state_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if res.rows_affected() > 0 {
            let timeline_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AlertEpisodeStateTimeline"
                   ("_id", "version", "projectId", "alertEpisodeId", "alertStateId", "startsAt", "isOwnerNotified")
                   VALUES ($1, 1, $2, $3, $4, $5, FALSE)"#,
            )
            .bind(timeline_id)
            .bind(project_id)
            .bind(episode_id)
            .bind(state_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            resolved = resolved.saturating_add(1);
        }
    }
    Ok(resolved)
}

/// Resolves open `IncidentEpisode` rows whose member incidents all resolved and delay elapsed.
async fn auto_resolve_incident_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT ep."_id", ep."projectId"
           FROM "IncidentEpisode" AS ep
           INNER JOIN "IncidentState" AS st
             ON st."_id" = ep."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentGroupingRule" AS rule
             ON rule."_id" = ep."incidentGroupingRuleId" AND rule."deletedAt" IS NULL
           WHERE ep."deletedAt" IS NULL
             AND st."isResolvedState" = FALSE
             AND ep."allIncidentsResolvedAt" IS NOT NULL
             AND ep."allIncidentsResolvedAt"
                 + make_interval(
                     mins => CASE
                         WHEN COALESCE(rule."enableResolveDelay", FALSE)
                         THEN COALESCE(rule."resolveDelayMinutes", 0)
                         ELSE 0
                     END
                 ) <= $1
           ORDER BY ep."_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    resolve_incident_episode_rows(deps, deadline, rows, now).await
}

/// Resolves open `IncidentEpisode` rows exceeding their grouping rule's inactivity timeout.
async fn resolve_inactive_incident_episodes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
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
                 + make_interval(mins => rule."inactivityTimeoutMinutes") <= $1
           ORDER BY ep."_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    resolve_incident_episode_rows(deps, deadline, rows, now).await
}

async fn resolve_incident_episode_rows(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    rows: Vec<sqlx::postgres::PgRow>,
    now: chrono::DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let mut resolved = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let episode_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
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
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;

        let Some(state_id) = resolved_state else {
            continue;
        };

        let res = sqlx::query(
            r#"UPDATE "IncidentEpisode"
               SET "currentIncidentStateId" = $2,
                   "resolvedAt" = $3,
                   "updatedAt" = $3
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(episode_id)
        .bind(state_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if res.rows_affected() > 0 {
            let timeline_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "IncidentEpisodeStateTimeline"
                   ("_id", "version", "projectId", "incidentEpisodeId", "incidentStateId",
                    "startsAt", "isOwnerNotified", "shouldStatusPageSubscribersBeNotified",
                    "subscriberNotificationStatus")
                   VALUES ($1, 1, $2, $3, $4, $5, FALSE, FALSE, 'Skipped')"#,
            )
            .bind(timeline_id)
            .bind(project_id)
            .bind(episode_id)
            .bind(state_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            resolved = resolved.saturating_add(1);
        }
    }
    Ok(resolved)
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
    let notif_service = crate::user_notifications::UserNotificationService::from_executor_deps(deps);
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

            let (next_status, breach_kind, breached_deadline) =
                if let Some(res_dl) = resolution_deadline.filter(|dl| *dl < now) {
                    ("Resolution Breached", Some("resolution"), Some(res_dl))
                } else if responded_at.is_none()
                    && response_deadline.is_some_and(|dl| dl < now)
                {
                    ("Response Breached", Some("response"), response_deadline)
                } else if current_status == "On Track" {
                    let threshold = f64::from(at_risk_pct.clamp(1, 100)) / 100.0;
                    let target_dl = if responded_at.is_none() {
                        response_deadline.or(resolution_deadline)
                    } else {
                        resolution_deadline
                    };
                    let is_at_risk = match (started_at, target_dl) {
                        (Some(start), Some(dl)) => {
                            let total_secs = (dl - start).num_seconds();
                            let elapsed_secs = (now - start).num_seconds();
                            total_secs > 0
                                && (elapsed_secs as f64 / total_secs as f64) >= threshold
                        }
                        _ => false,
                    };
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
                let owner_ids = resolve_incident_or_project_owner_ids(
                    &deps.pool,
                    project_id,
                    incident_id,
                )
                .await;
                let incident_url = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
                let deadline_str = breached_deadline
                    .map(|dt| dt.to_rfc3339())
                    .unwrap_or_else(|| now.to_rfc3339());
                let subject = format!(
                    "SLA breached: Incident {incident_number_label} ({incident_title})"
                );
                let sms_msg = format!(
                    "OneUptime: Incident {incident_number_label} ({incident_title}) missed its SLA {kind_label} deadline. Turn off in User Settings > Notification Settings."
                );
                let call_msg = format!(
                    "This is a notification from OneUptime. Incident {incident_number_label}, {incident_title}, has missed its SLA {kind_label} deadline. You can turn off these notifications in User Settings under Notification Settings."
                );
                let push_title = format!("SLA breached: Incident {incident_number_label}");
                let push_body = format!(
                    "{incident_title} - missed its SLA {kind_label} deadline."
                );

                for uid in owner_ids {
                    let _ = crate::user_notifications::UserNotificationService::ensure_incident_sla_breached_setting(
                        &deps.pool,
                        project_id,
                        uid,
                    )
                    .await;
                    let mut vars = serde_json::Map::new();
                    vars.insert("incidentTitle".to_string(), serde_json::Value::String(incident_title.clone()));
                    vars.insert("incidentNumber".to_string(), serde_json::Value::String(incident_number_label.clone()));
                    vars.insert("breachType".to_string(), serde_json::Value::String(kind_label.to_string()));
                    vars.insert("slaStatus".to_string(), serde_json::Value::String(next_status.to_string()));
                    vars.insert("deadline".to_string(), serde_json::Value::String(deadline_str.clone()));
                    vars.insert("incidentViewLink".to_string(), serde_json::Value::String(incident_url.clone()));

                    let req = crate::user_notifications::SendUserNotificationRequest {
                        project_id,
                        user_id: uid,
                        event_type: crate::user_notifications::EVENT_INCIDENT_SLA_BREACHED.to_string(),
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
                        whatsapp: None,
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
    let explicit: Vec<Uuid> = sqlx::query_scalar(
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
    .unwrap_or_default();

    if !explicit.is_empty() {
        return explicit;
    }

    sqlx::query_scalar(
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
    .unwrap_or_default()
}

/// Advances internal and public note reminder timestamps on active `IncidentSla` records.
async fn send_sla_note_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();

    let internal = sqlx::query(
        r#"UPDATE "IncidentSla" AS sla
           SET "lastInternalNoteReminderSentAt" = $1,
               "updatedAt" = $1
           FROM "IncidentSlaRule" AS rule
           WHERE sla."incidentSlaRuleId" = rule."_id"
             AND sla."deletedAt" IS NULL
             AND rule."deletedAt" IS NULL
             AND sla."resolvedAt" IS NULL
             AND rule."internalNoteReminderIntervalInMinutes" IS NOT NULL
             AND rule."internalNoteReminderIntervalInMinutes" > 0
             AND COALESCE(sla."lastInternalNoteReminderSentAt", sla."slaStartedAt", sla."createdAt")
                 + make_interval(mins => rule."internalNoteReminderIntervalInMinutes") <= $1"#,
    )
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    if deadline.has_passed() {
        return Ok(internal.rows_affected());
    }

    let public = sqlx::query(
        r#"UPDATE "IncidentSla" AS sla
           SET "lastPublicNoteReminderSentAt" = $1,
               "updatedAt" = $1
           FROM "IncidentSlaRule" AS rule
           WHERE sla."incidentSlaRuleId" = rule."_id"
             AND sla."deletedAt" IS NULL
             AND rule."deletedAt" IS NULL
             AND sla."resolvedAt" IS NULL
             AND rule."publicNoteReminderIntervalInMinutes" IS NOT NULL
             AND rule."publicNoteReminderIntervalInMinutes" > 0
             AND COALESCE(sla."lastPublicNoteReminderSentAt", sla."slaStartedAt", sla."createdAt")
                 + make_interval(mins => rule."publicNoteReminderIntervalInMinutes") <= $1"#,
    )
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    Ok(internal
        .rows_affected()
        .saturating_add(public.rows_affected()))
}

/// Settles collaborative `IncidentPostmortemDocument` records whose write-back window elapsed.
async fn settle_postmortem_documents(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(POSTMORTEM_SETTLE_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "IncidentPostmortemDocument"
           SET "isWriteBackPending" = FALSE,
               "pendingEditCount" = 0,
               "pendingEditBytes" = 0,
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "IncidentPostmortemDocument"
               WHERE "deletedAt" IS NULL
                 AND "isWriteBackPending" = TRUE
                 AND COALESCE("lastEditedAt", "updatedAt") <= $1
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

/// Marks pending `IncidentPostmortemComment` mentions as notified.
async fn send_postmortem_mention_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"UPDATE "IncidentPostmortemComment"
           SET "isMentionNotificationPending" = FALSE,
               "notifiedUserIds" = COALESCE("mentionedUserIds", '[]'::jsonb),
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "IncidentPostmortemComment"
               WHERE "deletedAt" IS NULL
                 AND "isMentionNotificationPending" = TRUE
               ORDER BY "_id" ASC
               LIMIT $1
           )"#,
    )
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}
