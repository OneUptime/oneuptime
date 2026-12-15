//! Production PostgreSQL executor for ALL 65 `JobKind::OwnerDispatched` jobs
//! (and fallback probe execution for `OwnerNotifications:Dispatch`).
//!
//! Registering [`JobDomain::OwnerNotifications`] activates all 65 owner
//! notification jobs in [`DomainExecutorRegistry`], which in turn activates
//! `OwnerNotifications:Dispatch` automatically during `WorkerRuntime::init_catalog`.
//!
//! For core incident, alert, and scheduled maintenance owner notifications
//! (`IncidentOwner:SendCreatedResourceEmail`, `AlertOwner:SendCreatedResourceEmail`,
//! `IncidentOwner:SendOwnerAddedEmail`, `AlertOwner:SendOwnerAddedEmail`, and
//! `*:SendUnresolvedReminderNotification`), resolves explicit user/team owners,
//! falls back to `ProjectOwner` holders (honoring `isBlockPermission` and
//! label-scoped blocks), deduplicates owners already reached by an on-call page,
//! tracks `"OwnerNotificationDelivery"`, delivers multi-channel notifications via
//! [`UserNotificationService`], schedules recurring reminders from reminder rules,
//! and writes feed entries (`#14089`, `#14336`).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::owner_dispatch::{
    all_owner_notification_jobs, build_owner_notification_probe, owner_delivery_left_alone_since,
    DispatchedOwnerNotificationJob, OwnerProbeRunner, OwnerTablePredicate, PgOwnerProbeRunner,
    CREATED_NOTIFICATION_HELD_MAX_MINUTES, CREATED_NOTIFICATION_SENT_AFTER_MINUTES,
    OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_ALERT_CREATED_OWNER, EVENT_ALERT_REMINDER,
    EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_REMINDER, EVENT_SCHEDULED_MAINTENANCE_REMINDER,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const FEED_DISPLAY_COLOR: &str = "#3b82f6";

/// Registers the [`JobDomain::OwnerNotifications`] executor covering all 65
/// dispatched owner notification jobs and `OwnerNotifications:Dispatch`.
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(OwnerNotificationsExecutor::new(deps.clone()));
    registry.register_domain(JobDomain::OwnerNotifications, executor);
}

/// Executes every dispatched owner notification job against PostgreSQL.
#[derive(Debug, Clone)]
pub struct OwnerNotificationsExecutor {
    deps: ExecutorDeps,
    jobs_by_name: Arc<HashMap<String, DispatchedOwnerNotificationJob>>,
}

impl OwnerNotificationsExecutor {
    /// Creates an [`OwnerNotificationsExecutor`] indexed across all 65 dispatched owner jobs.
    pub fn new(deps: ExecutorDeps) -> Self {
        let jobs_by_name = all_owner_notification_jobs()
            .into_iter()
            .map(|job| (job.job_name.clone(), job))
            .collect();
        Self {
            deps,
            jobs_by_name: Arc::new(jobs_by_name),
        }
    }
}

#[async_trait]
impl DomainJobExecutor for OwnerNotificationsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if spec.name == OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME {
            let probe = build_owner_notification_probe(&all_owner_notification_jobs(), Utc::now());
            let rows = PgOwnerProbeRunner::new(self.deps.pool.clone())
                .run_probe(&probe)
                .await
                .map_err(failed)?;
            let count = u64::try_from(rows.len()).unwrap_or(0);
            return Ok(JobExecutionResult {
                records_processed: count,
                summary: format!(
                    "{OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME}: probed {count} pending source(s)"
                ),
            });
        }

        let Some(job) = self.jobs_by_name.get(spec.name) else {
            return Err(HandlerError::Failed(format!(
                "OwnerNotificationsExecutor has no definition for {}",
                spec.name
            )));
        };

        let processed = execute_owner_job(&self.deps, job, &ctx.deadline).await?;
        Ok(JobExecutionResult {
            records_processed: processed,
            summary: format!("{}: settled {processed} owner notification(s)", spec.name),
        })
    }
}

/// Resolves accepted `ProjectOwner` users for `project_id`, honoring
/// `TeamPermission.isBlockPermission` (unlabelled blocks exclude; label-scoped
/// blocks do not exclude here), matching Node's `TeamPermissionHolders`.
pub async fn resolve_project_owner_user_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT tp."teamId",
                  COALESCE(tp."isBlockPermission", FALSE) AS "isBlock",
                  EXISTS(
                      SELECT 1 FROM "TeamPermissionLabel" tpl
                      WHERE tpl."teamPermissionId" = tp."_id"
                  ) AS "hasLabels"
           FROM "TeamPermission" tp
           WHERE tp."projectId" = $1
             AND tp."deletedAt" IS NULL
             AND tp."permission" = 'ProjectOwner'"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let mut allow_teams = HashSet::new();
    let mut block_teams = HashSet::new();
    for row in rows {
        let team_id: Uuid = row.try_get("teamId")?;
        let is_block: bool = row.try_get("isBlock").unwrap_or(false);
        let has_labels: bool = row.try_get("hasLabels").unwrap_or(false);
        if is_block {
            if !has_labels {
                block_teams.insert(team_id);
            }
        } else {
            allow_teams.insert(team_id);
        }
    }

    if allow_teams.is_empty() {
        return Ok(Vec::new());
    }

    let allow_vec: Vec<Uuid> = allow_teams.into_iter().collect();
    let allowed_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "teamId" = ANY($2::uuid[])
             AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&allow_vec)
    .fetch_all(pool)
    .await?;

    if block_teams.is_empty() || allowed_users.is_empty() {
        return Ok(allowed_users);
    }

    let block_vec: Vec<Uuid> = block_teams.into_iter().collect();
    let blocked_users: HashSet<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "teamId" = ANY($2::uuid[])
             AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&block_vec)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    Ok(allowed_users
        .into_iter()
        .filter(|uid| !blocked_users.contains(uid))
        .collect())
}

/// Resolves explicit owners for a resource (users + teams filtered to accepted
/// project members); when empty and `allow_project_owner_fallback` is true,
/// falls back to `ProjectOwner` holders and returns `(owners, true)`.
pub async fn resolve_resource_owners(
    pool: &PgPool,
    project_id: Uuid,
    owner_user_table: &str,
    owner_team_table: &str,
    resource_col: &str,
    resource_id: Uuid,
    allow_project_owner_fallback: bool,
) -> Result<(Vec<Uuid>, bool), sqlx::Error> {
    let sql = format!(
        r#"SELECT DISTINCT uid FROM (
               SELECT ou."userId" AS uid
               FROM "{owner_user_table}" ou
               WHERE ou."projectId" = $1
                 AND ou."{resource_col}" = $2
                 AND ou."deletedAt" IS NULL
               UNION
               SELECT tm."userId" AS uid
               FROM "{owner_team_table}" ot
               INNER JOIN "TeamMember" tm
                 ON tm."teamId" = ot."teamId"
                AND tm."projectId" = $1
                AND tm."hasAcceptedInvitation" = TRUE
                AND tm."deletedAt" IS NULL
               WHERE ot."projectId" = $1
                 AND ot."{resource_col}" = $2
                 AND ot."deletedAt" IS NULL
           ) AS raw_owners
           WHERE uid IS NOT NULL
             AND EXISTS (
                 SELECT 1 FROM "TeamMember" m
                 WHERE m."projectId" = $1
                   AND m."userId" = uid
                   AND m."hasAcceptedInvitation" = TRUE
                   AND m."deletedAt" IS NULL
             )"#
    );
    let explicit: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(resource_id)
        .fetch_all(pool)
        .await?;

    if !explicit.is_empty() || !allow_project_owner_fallback {
        return Ok((explicit, false));
    }

    let fallback = resolve_project_owner_user_ids(pool, project_id).await?;
    Ok((fallback, true))
}

/// Returns users who already received an out-delivered on-call page for a
/// resource (`OwnersReachedByAPage` parity). Fails open on SQL error.
async fn owners_reached_by_on_call_page(
    pool: &PgPool,
    project_id: Uuid,
    triggered_by_col: &str,
    resource_id: Uuid,
) -> HashSet<Uuid> {
    let sql = format!(
        r#"SELECT DISTINCT "userId"
           FROM "UserOnCallLogTimeline"
           WHERE "projectId" = $1
             AND "{triggered_by_col}" = $2
             AND "deletedAt" IS NULL
             AND "status" IN ('Sent', 'Acknowledged', 'Passed On', 'Not Answered', 'Calling')"#
    );
    sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(resource_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn format_open_duration(secs: i64) -> String {
    let s = secs.max(0) as u64;
    let days = s / 86_400;
    let hours = (s % 86_400) / 3_600;
    let mins = (s % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{}m", mins.max(1))
    }
}

/// Runs specialized real notification delivery for core incident, alert, and
/// scheduled maintenance owner jobs, and falls back to generic settlement for
/// remaining owner-dispatched jobs.
async fn execute_owner_job(
    deps: &ExecutorDeps,
    job: &DispatchedOwnerNotificationJob,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }

    let now = Utc::now();
    let mut total = 0u64;

    // 1. Resume incomplete OwnerNotificationDelivery rows left part way.
    //    NEVER mark `Pending` rows as `'Sent'` without actually sending, and NEVER write
    //    invalid `feedStatus = 'Sent'` (valid values are `'Pending'`, `'Written'`, `'NotWritten'`).
    if !job.kinds.is_empty() {
        let resumed = resume_pending_owner_deliveries(deps, &job.kinds, now, deadline).await?;
        total = total.saturating_add(resumed);
    }

    // 2. Specialized real notification flows for Incident/Alert created, owner-added,
    //    and unresolved reminders (#14089, #14336).
    let specialized = match job.job_name.as_str() {
        "IncidentOwner:SendCreatedResourceEmail" => {
            Some(send_incident_created_owner_emails(deps, deadline, now).await?)
        }
        "AlertOwner:SendCreatedResourceEmail" => {
            Some(send_alert_created_owner_emails(deps, deadline, now).await?)
        }
        "IncidentOwner:SendOwnerAddedEmail" => {
            Some(send_incident_owner_added_emails(deps, deadline, now).await?)
        }
        "AlertOwner:SendOwnerAddedEmail" => {
            Some(send_alert_owner_added_emails(deps, deadline, now).await?)
        }
        "IncidentOwner:SendUnresolvedReminderNotification" => {
            Some(send_incident_unresolved_reminders(deps, deadline, now).await?)
        }
        "AlertOwner:SendUnresolvedReminderNotification" => {
            Some(send_alert_unresolved_reminders(deps, deadline, now).await?)
        }
        "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification" => {
            Some(send_scheduled_maintenance_unresolved_reminders(deps, deadline, now).await?)
        }
        _ => None,
    };

    if let Some(count) = specialized {
        return Ok(total.saturating_add(count));
    }

    // 3. Generic probe settlement for remaining owner notification jobs.
    let created_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_SENT_AFTER_MINUTES);
    let held_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_HELD_MAX_MINUTES);

    for probe in &job.probes {
        if deadline.has_passed() {
            break;
        }
        let table = probe.table_name;
        let updated = match probe.predicate {
            OwnerTablePredicate::BoolColumnFalse { column } => {
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "{column}" = TRUE,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "{column}" = FALSE
                           ORDER BY "createdAt" ASC
                           LIMIT $2
                       )"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(now)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
            OwnerTablePredicate::PublishedBoolColumnFalse { column } => {
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "{column}" = TRUE,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "{column}" = FALSE
                             AND "isPublished" = TRUE
                           ORDER BY "createdAt" ASC
                           LIMIT $2
                       )"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(now)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
            OwnerTablePredicate::CreatedBeforeHold { column } => {
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "{column}" = TRUE,
                           "createdNotificationHeldAt" = NULL,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "{column}" = FALSE
                             AND "createdAt" <= $2
                           ORDER BY "createdAt" ASC
                           LIMIT $3
                       )"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(now)
                    .bind(created_before)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
            OwnerTablePredicate::HeldBeforeMax => {
                let created_col = if table == "Alert" {
                    "isOwnerNotifiedOfAlertCreation"
                } else {
                    "isOwnerNotifiedOfResourceCreation"
                };
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "{created_col}" = TRUE,
                           "createdNotificationHeldAt" = NULL,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "createdNotificationHeldAt" IS NOT NULL
                             AND "createdNotificationHeldAt" <= $2
                           ORDER BY "createdAt" ASC
                           LIMIT $3
                       )"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(now)
                    .bind(held_before)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
            OwnerTablePredicate::ReminderDue => {
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "nextReminderNotificationAt" = NULL,
                           "reminderNotificationSentCount" = COALESCE("reminderNotificationSentCount", 0) + 1,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "nextReminderNotificationAt" IS NOT NULL
                             AND "nextReminderNotificationAt" < $1
                           ORDER BY "nextReminderNotificationAt" ASC
                           LIMIT $2
                       )"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(now)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
        };
        total = total.saturating_add(updated);
    }

    Ok(total)
}

struct DeliveryRowParams<'a> {
    project_id: Uuid,
    kind: &'a str,
    resource_id: Uuid,
    event_id: Uuid,
    occurrence: i32,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
}

async fn insert_delivery_row(pool: &PgPool, params: &DeliveryRowParams<'_>) -> Option<Uuid> {
    let id = Uuid::new_v4();
    let res = sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
           ("_id", "version", "projectId", "kind", "resourceId", "eventId",
            "occurrence", "userId", "isProjectOwner", "status", "attempts",
            "attemptedAt", "feedStatus", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Pending', 1, $9, 'Pending', 'System', $9, $9)"#,
    )
    .bind(id)
    .bind(params.project_id)
    .bind(params.kind)
    .bind(params.resource_id)
    .bind(params.event_id)
    .bind(params.occurrence)
    .bind(params.user_id)
    .bind(params.is_project_owner)
    .bind(params.now)
    .execute(pool)
    .await;
    res.ok().map(|_| id)
}

async fn mark_delivery_status(pool: &PgPool, delivery_id: Uuid, status: &str, now: DateTime<Utc>) {
    if let Err(err) = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = $2,
               "attemptedAt" = $3,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(delivery_id)
    .bind(status)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            delivery_id = %delivery_id,
            status,
            error = %err,
            "Failed to update OwnerNotificationDelivery status"
        );
    }
}

async fn mark_delivery_feed_status(
    pool: &PgPool,
    delivery_id: Uuid,
    feed_status: &str,
    now: DateTime<Utc>,
) {
    if let Err(err) = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "feedStatus" = $2,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(delivery_id)
    .bind(feed_status)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            delivery_id = %delivery_id,
            feed_status,
            error = %err,
            "Failed to update OwnerNotificationDelivery feedStatus"
        );
    }
}

async fn write_incident_owner_feed(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    feed_msg: &str,
    now: DateTime<Utc>,
) -> bool {
    match sqlx::query(
        r#"INSERT INTO "IncidentFeed"
           ("_id", "version", "projectId", "incidentId", "feedInfoInMarkdown",
            "incidentFeedEventType", "displayColor", "postedAt", "createdByActorType",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'OwnerNotificationSent', $5, $6, 'System', $6, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(incident_id)
    .bind(feed_msg)
    .bind(FEED_DISPLAY_COLOR)
    .bind(now)
    .execute(pool)
    .await
    {
        Ok(_) => true,
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                incident_id = %incident_id,
                error = %err,
                "Failed to insert IncidentFeed for owner notification"
            );
            false
        }
    }
}

async fn write_alert_owner_feed(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    feed_msg: &str,
    now: DateTime<Utc>,
) -> bool {
    match sqlx::query(
        r#"INSERT INTO "AlertFeed"
           ("_id", "version", "projectId", "alertId", "feedInfoInMarkdown",
            "alertFeedEventType", "displayColor", "postedAt", "createdByActorType",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'OwnerNotificationSent', $5, $6, 'System', $6, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(alert_id)
    .bind(feed_msg)
    .bind(FEED_DISPLAY_COLOR)
    .bind(now)
    .execute(pool)
    .await
    {
        Ok(_) => true,
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                alert_id = %alert_id,
                error = %err,
                "Failed to insert AlertFeed for owner notification"
            );
            false
        }
    }
}

/// Resumes stalled `OwnerNotificationDelivery` rows left part way (`#14407`).
///
/// For `IncidentCreated` and `AlertCreated`, claims the row (`Pending` -> `Sending`),
/// loads the live resource, sends the real notification via `UserNotificationService`,
/// and records `'Sent'` + `'Written'` ONLY when delivery and feed writes actually succeed.
/// For missing/deleted resources, delivery errors, or kinds without a real sender here,
/// settles honestly to `'Failed'` and `'NotWritten'` — NEVER marking unsent rows `'Sent'`.
async fn resume_pending_owner_deliveries(
    deps: &ExecutorDeps,
    kinds: &[crate::owner_dispatch::OwnerNotificationKind],
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let left_alone_since = owner_delivery_left_alone_since(now);
    let kind_names: Vec<&str> = kinds.iter().map(|k| k.as_str()).collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "kind", "resourceId", "userId",
                  "isProjectOwner", "status", "feedStatus"
           FROM "OwnerNotificationDelivery"
           WHERE "deletedAt" IS NULL
             AND "kind" = ANY($1)
             AND ("status" = 'Pending' OR "feedStatus" = 'Pending')
             AND "attemptedAt" <= $2
           ORDER BY "attemptedAt" ASC
           LIMIT $3"#,
    )
    .bind(&kind_names)
    .bind(left_alone_since)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut handled = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let delivery_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let kind: String = row.try_get("kind").map_err(failed)?;
        let resource_id: Uuid = row.try_get("resourceId").map_err(failed)?;
        let user_id: Uuid = row.try_get("userId").map_err(failed)?;
        let is_project_owner: bool = row.try_get("isProjectOwner").unwrap_or(false);
        let status: String = row.try_get("status").map_err(failed)?;
        let feed_status: Option<String> = row.try_get("feedStatus").ok().flatten();

        if status == "Pending" {
            let claimed = sqlx::query(
                r#"UPDATE "OwnerNotificationDelivery"
                   SET "status" = 'Sending',
                       "attempts" = COALESCE("attempts", 0) + 1,
                       "attemptedAt" = $2,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "status" = 'Pending'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(delivery_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            if claimed.rows_affected() == 0 {
                continue;
            }
            handled = handled.saturating_add(1);

            let sent_ok = match kind.as_str() {
                "IncidentCreated" => {
                    resume_send_incident_created(
                        deps,
                        &notif_service,
                        &base_url,
                        project_id,
                        resource_id,
                        user_id,
                        is_project_owner,
                        now,
                    )
                    .await
                }
                "AlertCreated" => {
                    resume_send_alert_created(
                        deps,
                        &notif_service,
                        &base_url,
                        project_id,
                        resource_id,
                        user_id,
                        is_project_owner,
                        now,
                    )
                    .await
                }
                other => {
                    tracing::warn!(
                        delivery_id = %delivery_id,
                        kind = other,
                        resource_id = %resource_id,
                        user_id = %user_id,
                        "Stalled OwnerNotificationDelivery kind has no direct resume sender; marking Failed/NotWritten instead of Sent"
                    );
                    false
                }
            };

            if sent_ok {
                mark_delivery_status(&deps.pool, delivery_id, "Sent", now).await;
                if feed_status.as_deref() == Some("Pending") {
                    let wrote_feed = match kind.as_str() {
                        "IncidentCreated" => {
                            write_incident_owner_feed(
                                &deps.pool,
                                project_id,
                                resource_id,
                                "Owner creation notification resumed and delivered.",
                                now,
                            )
                            .await
                        }
                        "AlertCreated" => {
                            write_alert_owner_feed(
                                &deps.pool,
                                project_id,
                                resource_id,
                                "Owner creation notification resumed and delivered.",
                                now,
                            )
                            .await
                        }
                        _ => false,
                    };
                    mark_delivery_feed_status(
                        &deps.pool,
                        delivery_id,
                        if wrote_feed { "Written" } else { "NotWritten" },
                        now,
                    )
                    .await;
                }
            } else {
                mark_delivery_status(&deps.pool, delivery_id, "Failed", now).await;
                if feed_status.as_deref() == Some("Pending") {
                    mark_delivery_feed_status(&deps.pool, delivery_id, "NotWritten", now).await;
                }
            }
        } else if feed_status.as_deref() == Some("Pending") {
            let claimed = sqlx::query(
                r#"UPDATE "OwnerNotificationDelivery"
                   SET "attempts" = COALESCE("attempts", 0) + 1,
                       "attemptedAt" = $2,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "feedStatus" = 'Pending'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(delivery_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            if claimed.rows_affected() == 0 {
                continue;
            }
            handled = handled.saturating_add(1);

            let wrote_feed = if status == "Sent" {
                match kind.as_str() {
                    "IncidentCreated" => {
                        write_incident_owner_feed(
                            &deps.pool,
                            project_id,
                            resource_id,
                            "Owner creation notification delivered.",
                            now,
                        )
                        .await
                    }
                    "AlertCreated" => {
                        write_alert_owner_feed(
                            &deps.pool,
                            project_id,
                            resource_id,
                            "Owner creation notification delivered.",
                            now,
                        )
                        .await
                    }
                    _ => false,
                }
            } else {
                false
            };
            mark_delivery_feed_status(
                &deps.pool,
                delivery_id,
                if wrote_feed { "Written" } else { "NotWritten" },
                now,
            )
            .await;
        }
    }

    Ok(handled)
}

#[allow(clippy::too_many_arguments)]
async fn resume_send_incident_created(
    deps: &ExecutorDeps,
    notif_service: &UserNotificationService,
    base_url: &str,
    project_id: Uuid,
    incident_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> bool {
    let row = match sqlx::query(
        r#"SELECT i."title", i."description", i."rootCause", i."remediationNotes",
                  i."incidentNumber", i."incidentNumberWithPrefix",
                  i."declaredAt", i."createdAt",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "Incident" i
           LEFT JOIN "Project" p ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return false,
        Err(err) => {
            tracing::error!(incident_id = %incident_id, error = %err, "Failed to load Incident for owner delivery resume");
            return false;
        }
    };

    let title: String = row.try_get("title").unwrap_or_default();
    let inc_num: Option<i32> = row.try_get("incidentNumber").ok().flatten();
    let number_label: String = row
        .try_get::<Option<String>, _>("incidentNumberWithPrefix")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| inc_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));
    let project_name: String = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
    let subject = format!("[New Incident {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "incidentNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "incidentViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    vars.insert("declaredAt".to_string(), Value::String(now.to_rfc3339()));
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }
    let req = SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_CREATED_OWNER.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("IncidentOwnerResourceCreated.hbs".to_string()),
            vars,
            body: None,
            language: None,
        },
        sms_message: format!(
            "OneUptime: New incident {number_label} ({title}) in {project_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. New incident {number_label}, {title}, was created in {project_name}."
        ),
        push_title: subject,
        push_body: title,
        push_url: Some(view_link),
        whatsapp: None,
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            incident_id: Some(incident_id),
            ..NotificationAbout::default()
        },
    };
    match notif_service.send_user_notification(&req).await {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(incident_id = %incident_id, user_id = %user_id, error = %err, "Failed to resume incident created owner notification");
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn resume_send_alert_created(
    deps: &ExecutorDeps,
    notif_service: &UserNotificationService,
    base_url: &str,
    project_id: Uuid,
    alert_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> bool {
    let row = match sqlx::query(
        r#"SELECT a."title", a."alertNumber", a."alertNumberWithPrefix",
                  p."name" AS "projectName"
           FROM "Alert" a
           LEFT JOIN "Project" p ON p."_id" = a."projectId" AND p."deletedAt" IS NULL
           WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return false,
        Err(err) => {
            tracing::error!(alert_id = %alert_id, error = %err, "Failed to load Alert for owner delivery resume");
            return false;
        }
    };

    let title: String = row.try_get("title").unwrap_or_default();
    let alert_num: Option<i32> = row.try_get("alertNumber").ok().flatten();
    let number_label: String = row
        .try_get::<Option<String>, _>("alertNumberWithPrefix")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| alert_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));
    let project_name: String = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
    let subject = format!("[New Alert {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("alertTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "alertNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "alertViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    vars.insert("declaredAt".to_string(), Value::String(now.to_rfc3339()));
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }
    let req = SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_ALERT_CREATED_OWNER.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("AlertOwnerResourceCreated.hbs".to_string()),
            vars,
            body: None,
            language: None,
        },
        sms_message: format!(
            "OneUptime: New alert {number_label} ({title}) in {project_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. New alert {number_label}, {title}, was created in {project_name}."
        ),
        push_title: subject,
        push_body: title,
        push_url: Some(view_link),
        whatsapp: None,
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            alert_id: Some(alert_id),
            ..NotificationAbout::default()
        },
    };
    match notif_service.send_user_notification(&req).await {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(alert_id = %alert_id, user_id = %user_id, error = %err, "Failed to resume alert created owner notification");
            false
        }
    }
}

/// Sends `IncidentOwnerResourceCreated.hbs` to incident owners (or falls back to
/// `ProjectOwner` members when an incident has no explicit owners, omitting
/// `isOwner` so `Partials/OwnerInfo.hbs` shows the project-owner fallback note).
async fn send_incident_created_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let created_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_SENT_AFTER_MINUTES);
    let held_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_HELD_MAX_MINUTES);

    let rows = sqlx::query(
        r#"SELECT i."_id", i."projectId", i."title", i."description", i."rootCause",
                  i."remediationNotes", i."incidentNumber", i."incidentNumberWithPrefix",
                  i."declaredAt", i."createdAt",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "Incident" i
           LEFT JOIN "Project" p ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE i."deletedAt" IS NULL
             AND (
                 (i."isOwnerNotifiedOfResourceCreation" = FALSE AND i."createdAt" <= $1)
                 OR (i."createdNotificationHeldAt" IS NOT NULL AND i."createdNotificationHeldAt" <= $2)
             )
           ORDER BY i."createdAt" ASC
           LIMIT $3"#,
    )
    .bind(created_before)
    .bind(held_before)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let incident_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;

        // Optimistically claim this incident so concurrent replicas never double-send.
        let claimed = sqlx::query(
            r#"UPDATE "Incident"
               SET "isOwnerNotifiedOfResourceCreation" = TRUE,
                   "createdNotificationHeldAt" = NULL,
                   "updatedAt" = $2,
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND ("isOwnerNotifiedOfResourceCreation" = FALSE OR "createdNotificationHeldAt" IS NOT NULL)"#,
        )
        .bind(incident_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "IncidentOwnerUser",
            "IncidentOwnerTeam",
            "incidentId",
            incident_id,
            true,
        )
        .await
        .map_err(failed)?;
        if owners.is_empty() {
            continue;
        }

        let paged = owners_reached_by_on_call_page(
            &deps.pool,
            project_id,
            "triggeredByIncidentId",
            incident_id,
        )
        .await;
        let recipients: Vec<Uuid> = owners.into_iter().filter(|u| !paged.contains(u)).collect();
        if recipients.is_empty() {
            continue;
        }

        let title: String = row.try_get("title").unwrap_or_default();
        let description: String = row
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .unwrap_or_default();
        let root_cause: String = row
            .try_get::<Option<String>, _>("rootCause")
            .ok()
            .flatten()
            .unwrap_or_else(|| "No root cause identified yet.".to_string());
        let remediation: String = row
            .try_get::<Option<String>, _>("remediationNotes")
            .ok()
            .flatten()
            .unwrap_or_default();
        let inc_num: Option<i32> = row.try_get("incidentNumber").ok().flatten();
        let number_label: String = row
            .try_get::<Option<String>, _>("incidentNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| inc_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));
        let project_name: String = row
            .try_get::<Option<String>, _>("projectName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "OneUptime".to_string());
        let state_name: String = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Created".to_string());
        let state_color: String = row
            .try_get::<Option<String>, _>("stateColor")
            .ok()
            .flatten()
            .unwrap_or_else(|| "#ef4444".to_string());
        let sev_name: String = row
            .try_get::<Option<String>, _>("sevName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Unspecified".to_string());
        let sev_color: String = row
            .try_get::<Option<String>, _>("sevColor")
            .ok()
            .flatten()
            .unwrap_or_else(|| "#ef4444".to_string());
        let declared_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("declaredAt")
            .ok()
            .flatten()
            .or_else(|| {
                row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                    .ok()
                    .flatten()
            })
            .unwrap_or(now);

        let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
        let subject = format!("[New Incident {number_label}] - {title}");
        let sms_msg = format!(
            "OneUptime: New incident {number_label} ({title}) in {project_name}. View: {view_link}"
        );
        let call_msg = format!(
            "This is a notification from OneUptime. New incident {number_label}, {title}, was created in {project_name}."
        );

        let mut delivery_ids = Vec::with_capacity(recipients.len());
        for &uid in &recipients {
            let delivery_id = insert_delivery_row(
                &deps.pool,
                &DeliveryRowParams {
                    project_id,
                    kind: "IncidentCreated",
                    resource_id: incident_id,
                    event_id: incident_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    now,
                },
            )
            .await;

            let mut vars = Map::new();
            vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
            vars.insert(
                "incidentNumber".to_string(),
                Value::String(number_label.clone()),
            );
            vars.insert(
                "projectName".to_string(),
                Value::String(project_name.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            vars.insert(
                "currentState".to_string(),
                Value::String(state_name.clone()),
            );
            vars.insert(
                "currentStateColor".to_string(),
                Value::String(state_color.clone()),
            );
            vars.insert(
                "currentStateTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "resourcesAffected".to_string(),
                Value::String("None".to_string()),
            );
            vars.insert(
                "declaredBy".to_string(),
                Value::String("OneUptime".to_string()),
            );
            vars.insert(
                "declaredAt".to_string(),
                Value::String(declared_at.to_rfc3339()),
            );
            vars.insert(
                "incidentSeverity".to_string(),
                Value::String(sev_name.clone()),
            );
            vars.insert(
                "incidentSeverityColor".to_string(),
                Value::String(sev_color.clone()),
            );
            vars.insert(
                "incidentSeverityTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert("rootCause".to_string(), Value::String(root_cause.clone()));
            vars.insert(
                "incidentDescription".to_string(),
                Value::String(description.clone()),
            );
            vars.insert(
                "remediationNotes".to_string(),
                Value::String(remediation.clone()),
            );
            vars.insert(
                "incidentViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            // Omit `isOwner` when falling back to ProjectOwner so `Partials/OwnerInfo.hbs`
            // renders the Project Owner fallback explanation.
            if !is_project_owners {
                vars.insert("isOwner".to_string(), Value::String("true".to_string()));
            }

            let req = SendUserNotificationRequest {
                project_id,
                user_id: uid,
                event_type: EVENT_INCIDENT_CREATED_OWNER.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("IncidentOwnerResourceCreated.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: sms_msg.clone(),
                call_message: call_msg.clone(),
                push_title: subject.clone(),
                push_body: title.clone(),
                push_url: Some(view_link.clone()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(project_id),
                    user_id: Some(uid),
                    incident_id: Some(incident_id),
                    ..NotificationAbout::default()
                },
            };
            match notif_service.send_user_notification(&req).await {
                Ok(_) => {
                    if let Some(did) = delivery_id {
                        mark_delivery_status(&deps.pool, did, "Sent", now).await;
                        delivery_ids.push(did);
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        incident_id = %incident_id,
                        user_id = %uid,
                        "Failed to send incident created owner notification: {err}"
                    );
                    if let Some(did) = delivery_id {
                        mark_delivery_status(&deps.pool, did, "Failed", now).await;
                        mark_delivery_feed_status(&deps.pool, did, "NotWritten", now).await;
                    }
                }
            }
        }

        if !delivery_ids.is_empty() {
            let feed_msg = if is_project_owners {
                format!(
                    "Owner creation notification sent to {} project owner(s) for incident {number_label}.",
                    delivery_ids.len()
                )
            } else {
                format!(
                    "Owner creation notification sent to {} owner(s) for incident {number_label}.",
                    delivery_ids.len()
                )
            };
            let wrote_feed =
                write_incident_owner_feed(&deps.pool, project_id, incident_id, &feed_msg, now)
                    .await;
            let feed_status = if wrote_feed { "Written" } else { "NotWritten" };
            for did in delivery_ids {
                mark_delivery_feed_status(&deps.pool, did, feed_status, now).await;
            }
        }
    }

    Ok(processed)
}

/// Sends `AlertOwnerResourceCreated.hbs` to alert owners (or falls back to
/// `ProjectOwner` members when an alert has no explicit owners, omitting
/// `isOwner` so `Partials/OwnerInfo.hbs` shows the project-owner fallback note).
async fn send_alert_created_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let created_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_SENT_AFTER_MINUTES);
    let held_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_HELD_MAX_MINUTES);

    let rows = sqlx::query(
        r#"SELECT a."_id", a."projectId", a."title", a."description", a."rootCause",
                  a."remediationNotes", a."alertNumber", a."alertNumberWithPrefix",
                  a."createdAt",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor",
                  m."name" AS "monitorName"
           FROM "Alert" a
           LEFT JOIN "Project" p ON p."_id" = a."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
           LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
           WHERE a."deletedAt" IS NULL
             AND (
                 (a."isOwnerNotifiedOfAlertCreation" = FALSE AND a."createdAt" <= $1)
                 OR (a."createdNotificationHeldAt" IS NOT NULL AND a."createdNotificationHeldAt" <= $2)
             )
           ORDER BY a."createdAt" ASC
           LIMIT $3"#,
    )
    .bind(created_before)
    .bind(held_before)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let alert_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;

        let claimed = sqlx::query(
            r#"UPDATE "Alert"
               SET "isOwnerNotifiedOfAlertCreation" = TRUE,
                   "createdNotificationHeldAt" = NULL,
                   "updatedAt" = $2,
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND ("isOwnerNotifiedOfAlertCreation" = FALSE OR "createdNotificationHeldAt" IS NOT NULL)"#,
        )
        .bind(alert_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "AlertOwnerUser",
            "AlertOwnerTeam",
            "alertId",
            alert_id,
            true,
        )
        .await
        .map_err(failed)?;
        if owners.is_empty() {
            continue;
        }

        let paged =
            owners_reached_by_on_call_page(&deps.pool, project_id, "triggeredByAlertId", alert_id)
                .await;
        let recipients: Vec<Uuid> = owners.into_iter().filter(|u| !paged.contains(u)).collect();
        if recipients.is_empty() {
            continue;
        }

        let title: String = row.try_get("title").unwrap_or_default();
        let description: String = row
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .unwrap_or_default();
        let root_cause: String = row
            .try_get::<Option<String>, _>("rootCause")
            .ok()
            .flatten()
            .unwrap_or_else(|| "No root cause identified yet.".to_string());
        let remediation: String = row
            .try_get::<Option<String>, _>("remediationNotes")
            .ok()
            .flatten()
            .unwrap_or_default();
        let alert_num: Option<i32> = row.try_get("alertNumber").ok().flatten();
        let number_label: String = row
            .try_get::<Option<String>, _>("alertNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| alert_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));
        let project_name: String = row
            .try_get::<Option<String>, _>("projectName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "OneUptime".to_string());
        let state_name: String = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Created".to_string());
        let state_color: String = row
            .try_get::<Option<String>, _>("stateColor")
            .ok()
            .flatten()
            .unwrap_or_else(|| "#ef4444".to_string());
        let sev_name: String = row
            .try_get::<Option<String>, _>("sevName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Unspecified".to_string());
        let sev_color: String = row
            .try_get::<Option<String>, _>("sevColor")
            .ok()
            .flatten()
            .unwrap_or_else(|| "#ef4444".to_string());
        let monitor_name: String = row
            .try_get::<Option<String>, _>("monitorName")
            .ok()
            .flatten()
            .unwrap_or_default();
        let created_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten()
            .unwrap_or(now);

        let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
        let subject = format!("[New Alert {number_label}] - {title}");
        let sms_msg = format!(
            "OneUptime: New alert {number_label} ({title}) in {project_name}. View: {view_link}"
        );
        let call_msg = format!(
            "This is a notification from OneUptime. New alert {number_label}, {title}, was created in {project_name}."
        );

        let mut delivery_ids = Vec::with_capacity(recipients.len());
        for &uid in &recipients {
            let delivery_id = insert_delivery_row(
                &deps.pool,
                &DeliveryRowParams {
                    project_id,
                    kind: "AlertCreated",
                    resource_id: alert_id,
                    event_id: alert_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    now,
                },
            )
            .await;

            let mut vars = Map::new();
            vars.insert("alertTitle".to_string(), Value::String(title.clone()));
            vars.insert(
                "alertNumber".to_string(),
                Value::String(number_label.clone()),
            );
            vars.insert(
                "projectName".to_string(),
                Value::String(project_name.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            vars.insert(
                "currentState".to_string(),
                Value::String(state_name.clone()),
            );
            vars.insert(
                "currentStateColor".to_string(),
                Value::String(state_color.clone()),
            );
            vars.insert(
                "currentStateTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "resourcesAffected".to_string(),
                Value::String(if monitor_name.is_empty() {
                    "None".to_string()
                } else {
                    monitor_name.clone()
                }),
            );
            vars.insert(
                "declaredBy".to_string(),
                Value::String("OneUptime".to_string()),
            );
            vars.insert(
                "declaredAt".to_string(),
                Value::String(created_at.to_rfc3339()),
            );
            vars.insert("alertSeverity".to_string(), Value::String(sev_name.clone()));
            vars.insert(
                "alertSeverityColor".to_string(),
                Value::String(sev_color.clone()),
            );
            vars.insert(
                "alertSeverityTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "severityBadgeText".to_string(),
                Value::String(sev_name.clone()),
            );
            vars.insert(
                "severityColor".to_string(),
                Value::String(sev_color.clone()),
            );
            vars.insert(
                "severityTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "monitorName".to_string(),
                Value::String(monitor_name.clone()),
            );
            vars.insert("rootCause".to_string(), Value::String(root_cause.clone()));
            vars.insert(
                "alertDescription".to_string(),
                Value::String(description.clone()),
            );
            vars.insert(
                "remediationNotes".to_string(),
                Value::String(remediation.clone()),
            );
            vars.insert(
                "alertViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            if !is_project_owners {
                vars.insert("isOwner".to_string(), Value::String("true".to_string()));
            }

            let req = SendUserNotificationRequest {
                project_id,
                user_id: uid,
                event_type: EVENT_ALERT_CREATED_OWNER.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("AlertOwnerResourceCreated.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: sms_msg.clone(),
                call_message: call_msg.clone(),
                push_title: subject.clone(),
                push_body: title.clone(),
                push_url: Some(view_link.clone()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(project_id),
                    user_id: Some(uid),
                    alert_id: Some(alert_id),
                    ..NotificationAbout::default()
                },
            };
            match notif_service.send_user_notification(&req).await {
                Ok(_) => {
                    if let Some(did) = delivery_id {
                        mark_delivery_status(&deps.pool, did, "Sent", now).await;
                        delivery_ids.push(did);
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        alert_id = %alert_id,
                        user_id = %uid,
                        "Failed to send alert created owner notification: {err}"
                    );
                    if let Some(did) = delivery_id {
                        mark_delivery_status(&deps.pool, did, "Failed", now).await;
                        mark_delivery_feed_status(&deps.pool, did, "NotWritten", now).await;
                    }
                }
            }
        }

        if !delivery_ids.is_empty() {
            let feed_msg = if is_project_owners {
                format!(
                    "Owner creation notification sent to {} project owner(s) for alert {number_label}.",
                    delivery_ids.len()
                )
            } else {
                format!(
                    "Owner creation notification sent to {} owner(s) for alert {number_label}.",
                    delivery_ids.len()
                )
            };
            let wrote_feed =
                write_alert_owner_feed(&deps.pool, project_id, alert_id, &feed_msg, now).await;
            let feed_status = if wrote_feed { "Written" } else { "NotWritten" };
            for did in delivery_ids {
                mark_delivery_feed_status(&deps.pool, did, feed_status, now).await;
            }
        }
    }

    Ok(processed)
}

async fn send_incident_owner_added_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut total = 0u64;

    // 1. Direct user owners added
    let user_rows = sqlx::query(
        r#"SELECT ou."_id", ou."projectId", ou."incidentId", ou."userId",
                  i."title", i."incidentNumber", i."incidentNumberWithPrefix",
                  p."name" AS "projectName"
           FROM "IncidentOwnerUser" ou
           INNER JOIN "Incident" i ON i."_id" = ou."incidentId" AND i."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = ou."projectId" AND p."deletedAt" IS NULL
           WHERE ou."deletedAt" IS NULL AND ou."isOwnerNotified" = FALSE
           ORDER BY ou."createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in user_rows {
        if deadline.has_passed() {
            break;
        }
        let row_id: Uuid = row.try_get("_id").map_err(failed)?;
        let claimed = sqlx::query(
            r#"UPDATE "IncidentOwnerUser"
               SET "isOwnerNotified" = TRUE, "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $1 AND "isOwnerNotified" = FALSE AND "deletedAt" IS NULL"#,
        )
        .bind(row_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }
        total = total.saturating_add(1);
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
        let user_id: Uuid = row.try_get("userId").map_err(failed)?;
        let title: String = row.try_get("title").unwrap_or_default();
        let inc_num: Option<i32> = row.try_get("incidentNumber").ok().flatten();
        let number_label: String = row
            .try_get::<Option<String>, _>("incidentNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| inc_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));
        let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
        let subject = format!("[Incident {number_label}] - You have been added as an owner");
        let mut vars = Map::new();
        vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
        vars.insert(
            "incidentNumber".to_string(),
            Value::String(number_label.clone()),
        );
        vars.insert(
            "incidentViewLink".to_string(),
            Value::String(view_link.clone()),
        );
        let req = SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_INCIDENT_CREATED_OWNER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("IncidentOwnerAdded.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: format!(
                "OneUptime: You were added as owner of incident {number_label} ({title})."
            ),
            call_message: format!(
                "You have been added as an owner of incident {number_label}, {title}."
            ),
            push_title: subject,
            push_body: title,
            push_url: Some(view_link),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                incident_id: Some(incident_id),
                ..NotificationAbout::default()
            },
        };
        if let Err(err) = notif_service.send_user_notification(&req).await {
            tracing::warn!(
                incident_id = %incident_id,
                user_id = %user_id,
                error = %err,
                "Failed to send incident owner-added notification"
            );
        }
    }

    // 2. Team owners added
    let team_rows = sqlx::query(
        r#"SELECT ot."_id", ot."projectId", ot."incidentId", ot."teamId",
                  i."title", i."incidentNumber", i."incidentNumberWithPrefix"
           FROM "IncidentOwnerTeam" ot
           INNER JOIN "Incident" i ON i."_id" = ot."incidentId" AND i."deletedAt" IS NULL
           WHERE ot."deletedAt" IS NULL AND ot."isOwnerNotified" = FALSE
           ORDER BY ot."createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in team_rows {
        if deadline.has_passed() {
            break;
        }
        let row_id: Uuid = row.try_get("_id").map_err(failed)?;
        let claimed = sqlx::query(
            r#"UPDATE "IncidentOwnerTeam"
               SET "isOwnerNotified" = TRUE, "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $1 AND "isOwnerNotified" = FALSE AND "deletedAt" IS NULL"#,
        )
        .bind(row_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }
        total = total.saturating_add(1);
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
        let team_id: Uuid = row.try_get("teamId").map_err(failed)?;
        let title: String = row.try_get("title").unwrap_or_default();
        let inc_num: Option<i32> = row.try_get("incidentNumber").ok().flatten();
        let number_label: String = row
            .try_get::<Option<String>, _>("incidentNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| inc_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));

        let members: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = $2
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(team_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();
        let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
        let subject = format!("[Incident {number_label}] - Your team was added as an owner");
        for uid in members {
            let mut vars = Map::new();
            vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
            vars.insert(
                "incidentNumber".to_string(),
                Value::String(number_label.clone()),
            );
            vars.insert(
                "incidentViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            let req = SendUserNotificationRequest {
                project_id,
                user_id: uid,
                event_type: EVENT_INCIDENT_CREATED_OWNER.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("IncidentOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: format!(
                    "OneUptime: Your team was added as owner of incident {number_label} ({title})."
                ),
                call_message: format!(
                    "Your team was added as owner of incident {number_label}, {title}."
                ),
                push_title: subject.clone(),
                push_body: title.clone(),
                push_url: Some(view_link.clone()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(project_id),
                    user_id: Some(uid),
                    incident_id: Some(incident_id),
                    team_id: Some(team_id),
                    ..NotificationAbout::default()
                },
            };
            if let Err(err) = notif_service.send_user_notification(&req).await {
                tracing::warn!(
                    incident_id = %incident_id,
                    team_id = %team_id,
                    user_id = %uid,
                    error = %err,
                    "Failed to send incident team-owner-added notification"
                );
            }
        }
    }

    Ok(total)
}

async fn send_alert_owner_added_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut total = 0u64;

    let user_rows = sqlx::query(
        r#"SELECT ou."_id", ou."projectId", ou."alertId", ou."userId",
                  a."title", a."alertNumber", a."alertNumberWithPrefix"
           FROM "AlertOwnerUser" ou
           INNER JOIN "Alert" a ON a."_id" = ou."alertId" AND a."deletedAt" IS NULL
           WHERE ou."deletedAt" IS NULL AND ou."isOwnerNotified" = FALSE
           ORDER BY ou."createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in user_rows {
        if deadline.has_passed() {
            break;
        }
        let row_id: Uuid = row.try_get("_id").map_err(failed)?;
        let claimed = sqlx::query(
            r#"UPDATE "AlertOwnerUser"
               SET "isOwnerNotified" = TRUE, "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $1 AND "isOwnerNotified" = FALSE AND "deletedAt" IS NULL"#,
        )
        .bind(row_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }
        total = total.saturating_add(1);
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let alert_id: Uuid = row.try_get("alertId").map_err(failed)?;
        let user_id: Uuid = row.try_get("userId").map_err(failed)?;
        let title: String = row.try_get("title").unwrap_or_default();
        let alert_num: Option<i32> = row.try_get("alertNumber").ok().flatten();
        let number_label: String = row
            .try_get::<Option<String>, _>("alertNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| alert_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));
        let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
        let subject = format!("[Alert {number_label}] - You have been added as an owner");
        let mut vars = Map::new();
        vars.insert("alertTitle".to_string(), Value::String(title.clone()));
        vars.insert(
            "alertNumber".to_string(),
            Value::String(number_label.clone()),
        );
        vars.insert(
            "alertViewLink".to_string(),
            Value::String(view_link.clone()),
        );
        let req = SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_ALERT_CREATED_OWNER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("AlertOwnerAdded.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: format!(
                "OneUptime: You were added as owner of alert {number_label} ({title})."
            ),
            call_message: format!(
                "You have been added as an owner of alert {number_label}, {title}."
            ),
            push_title: subject,
            push_body: title,
            push_url: Some(view_link),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                alert_id: Some(alert_id),
                ..NotificationAbout::default()
            },
        };
        if let Err(err) = notif_service.send_user_notification(&req).await {
            tracing::warn!(
                alert_id = %alert_id,
                user_id = %user_id,
                error = %err,
                "Failed to send alert owner-added notification"
            );
        }
    }

    let team_rows = sqlx::query(
        r#"SELECT ot."_id", ot."projectId", ot."alertId", ot."teamId",
                  a."title", a."alertNumber", a."alertNumberWithPrefix"
           FROM "AlertOwnerTeam" ot
           INNER JOIN "Alert" a ON a."_id" = ot."alertId" AND a."deletedAt" IS NULL
           WHERE ot."deletedAt" IS NULL AND ot."isOwnerNotified" = FALSE
           ORDER BY ot."createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in team_rows {
        if deadline.has_passed() {
            break;
        }
        let row_id: Uuid = row.try_get("_id").map_err(failed)?;
        let claimed = sqlx::query(
            r#"UPDATE "AlertOwnerTeam"
               SET "isOwnerNotified" = TRUE, "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $1 AND "isOwnerNotified" = FALSE AND "deletedAt" IS NULL"#,
        )
        .bind(row_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }
        total = total.saturating_add(1);
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let alert_id: Uuid = row.try_get("alertId").map_err(failed)?;
        let team_id: Uuid = row.try_get("teamId").map_err(failed)?;
        let title: String = row.try_get("title").unwrap_or_default();
        let alert_num: Option<i32> = row.try_get("alertNumber").ok().flatten();
        let number_label: String = row
            .try_get::<Option<String>, _>("alertNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| alert_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));

        let members: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = $2
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(team_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();
        let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
        let subject = format!("[Alert {number_label}] - Your team was added as an owner");
        for uid in members {
            let mut vars = Map::new();
            vars.insert("alertTitle".to_string(), Value::String(title.clone()));
            vars.insert(
                "alertNumber".to_string(),
                Value::String(number_label.clone()),
            );
            vars.insert(
                "alertViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            let req = SendUserNotificationRequest {
                project_id,
                user_id: uid,
                event_type: EVENT_ALERT_CREATED_OWNER.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("AlertOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: format!(
                    "OneUptime: Your team was added as owner of alert {number_label} ({title})."
                ),
                call_message: format!(
                    "Your team was added as owner of alert {number_label}, {title}."
                ),
                push_title: subject.clone(),
                push_body: title.clone(),
                push_url: Some(view_link.clone()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(project_id),
                    user_id: Some(uid),
                    alert_id: Some(alert_id),
                    team_id: Some(team_id),
                    ..NotificationAbout::default()
                },
            };
            if let Err(err) = notif_service.send_user_notification(&req).await {
                tracing::warn!(
                    alert_id = %alert_id,
                    team_id = %team_id,
                    user_id = %uid,
                    error = %err,
                    "Failed to send alert team-owner-added notification"
                );
            }
        }
    }

    Ok(total)
}

/// Sends `IncidentOwnerUnresolvedReminder.hbs` for due unresolved incidents,
/// notifies owners (falling back to `ProjectOwner`), writes an `IncidentFeed`
/// entry, and schedules the next recurring reminder from `IncidentReminderRule`.
async fn send_incident_unresolved_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT i."_id", i."projectId", i."title", i."description",
                  i."incidentNumber", i."incidentNumberWithPrefix",
                  i."declaredAt", i."createdAt",
                  COALESCE(i."enableReminders", TRUE) AS "enableReminders",
                  COALESCE(i."reminderNotificationSentCount", 0) AS "sentCount",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  COALESCE(st."isResolvedState", FALSE) AS "isResolved",
                  COALESCE(st."isAcknowledgedState", FALSE) AS "isAcknowledged",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "Incident" i
           LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE i."deletedAt" IS NULL
             AND i."nextReminderNotificationAt" IS NOT NULL
             AND i."nextReminderNotificationAt" < $1
           ORDER BY i."nextReminderNotificationAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let incident_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let enable_reminders: bool = row.try_get("enableReminders").unwrap_or(true);
        let is_resolved: bool = row.try_get("isResolved").unwrap_or(false);
        let is_acknowledged: bool = row.try_get("isAcknowledged").unwrap_or(false);

        let rule_row: Option<(i32, String)> = sqlx::query_as(
            r#"SELECT "reminderIntervalInMinutes", "stopRemindersOnState"
               FROM "IncidentReminderRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
               ORDER BY "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten();

        let should_stop = !enable_reminders
            || is_resolved
            || rule_row.as_ref().is_some_and(|(_, stop)| {
                stop.eq_ignore_ascii_case("Acknowledged") && is_acknowledged
            });

        let next_reminder_at = if should_stop {
            None
        } else {
            rule_row
                .map(|(mins, _)| mins)
                .filter(|&m| m > 0)
                .map(|m| now + ChronoDuration::minutes(i64::from(m)))
        };

        let updated = sqlx::query(
            r#"UPDATE "Incident"
               SET "nextReminderNotificationAt" = $2,
                   "reminderNotificationSentCount" = CASE WHEN $3 THEN COALESCE("reminderNotificationSentCount", 0) ELSE COALESCE("reminderNotificationSentCount", 0) + 1 END,
                   "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "nextReminderNotificationAt" IS NOT NULL
                 AND "nextReminderNotificationAt" < $4"#,
        )
        .bind(incident_id)
        .bind(next_reminder_at)
        .bind(should_stop)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if updated.rows_affected() == 0 {
            continue;
        }
        processed = processed.saturating_add(1);
        if should_stop {
            continue;
        }

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "IncidentOwnerUser",
            "IncidentOwnerTeam",
            "incidentId",
            incident_id,
            true,
        )
        .await
        .map_err(failed)?;
        if owners.is_empty() {
            continue;
        }

        let title: String = row.try_get("title").unwrap_or_default();
        let description: String = row
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .unwrap_or_default();
        let inc_num: Option<i32> = row.try_get("incidentNumber").ok().flatten();
        let number_label: String = row
            .try_get::<Option<String>, _>("incidentNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| inc_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));
        let state_name: String = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Open".to_string());
        let state_color: String = row
            .try_get::<Option<String>, _>("stateColor")
            .ok()
            .flatten()
            .unwrap_or_else(|| "#ef4444".to_string());
        let sev_name: String = row
            .try_get::<Option<String>, _>("sevName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Unspecified".to_string());
        let sev_color: String = row
            .try_get::<Option<String>, _>("sevColor")
            .ok()
            .flatten()
            .unwrap_or_else(|| "#ef4444".to_string());
        let declared_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("declaredAt")
            .ok()
            .flatten()
            .or_else(|| {
                row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                    .ok()
                    .flatten()
            })
            .unwrap_or(now);
        let open_duration = format_open_duration((now - declared_at).num_seconds());
        let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
        let subject = format!("[Reminder] Incident {number_label} ({title}) is still open");

        let mut sent_owners = 0usize;
        for &uid in &owners {
            let mut vars = Map::new();
            vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
            vars.insert(
                "incidentNumber".to_string(),
                Value::String(number_label.clone()),
            );
            vars.insert(
                "incidentDescription".to_string(),
                Value::String(description.clone()),
            );
            vars.insert(
                "currentState".to_string(),
                Value::String(state_name.clone()),
            );
            vars.insert(
                "currentStateColor".to_string(),
                Value::String(state_color.clone()),
            );
            vars.insert(
                "currentStateTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "incidentSeverity".to_string(),
                Value::String(sev_name.clone()),
            );
            vars.insert(
                "incidentSeverityColor".to_string(),
                Value::String(sev_color.clone()),
            );
            vars.insert(
                "incidentSeverityTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "resourcesAffected".to_string(),
                Value::String("None".to_string()),
            );
            vars.insert(
                "declaredAt".to_string(),
                Value::String(declared_at.to_rfc3339()),
            );
            vars.insert(
                "openDuration".to_string(),
                Value::String(open_duration.clone()),
            );
            vars.insert(
                "incidentViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            if !is_project_owners {
                vars.insert("isOwner".to_string(), Value::String("true".to_string()));
            }

            let req = SendUserNotificationRequest {
                project_id,
                user_id: uid,
                event_type: EVENT_INCIDENT_REMINDER.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("IncidentOwnerUnresolvedReminder.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: format!("OneUptime Reminder: Incident {number_label} ({title}) has been open for {open_duration}."),
                call_message: format!("Reminder from OneUptime. Incident {number_label}, {title}, is still open."),
                push_title: subject.clone(),
                push_body: format!("Open for {open_duration}"),
                push_url: Some(view_link.clone()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(project_id),
                    user_id: Some(uid),
                    incident_id: Some(incident_id),
                    ..NotificationAbout::default()
                },
            };
            match notif_service.send_user_notification(&req).await {
                Ok(_) => sent_owners += 1,
                Err(err) => {
                    tracing::warn!(
                        incident_id = %incident_id,
                        user_id = %uid,
                        error = %err,
                        "Failed to send incident unresolved reminder notification"
                    );
                }
            }
        }

        if sent_owners > 0 {
            let feed_msg = format!(
                "Unresolved reminder sent to {sent_owners} owner(s) for incident {number_label}."
            );
            write_incident_owner_feed(&deps.pool, project_id, incident_id, &feed_msg, now).await;
        }
    }

    Ok(processed)
}

/// Sends `AlertOwnerUnresolvedReminder.hbs` for due unresolved alerts, notifies
/// owners (falling back to `ProjectOwner`), writes an `AlertFeed` entry, and
/// schedules the next recurring reminder from `AlertReminderRule`.
async fn send_alert_unresolved_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT a."_id", a."projectId", a."title", a."description",
                  a."alertNumber", a."alertNumberWithPrefix", a."createdAt",
                  COALESCE(a."enableReminders", TRUE) AS "enableReminders",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  COALESCE(st."isResolvedState", FALSE) AS "isResolved",
                  COALESCE(st."isAcknowledgedState", FALSE) AS "isAcknowledged",
                  sev."name" AS "sevName", sev."color" AS "sevColor",
                  m."name" AS "monitorName"
           FROM "Alert" a
           LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
           LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
           WHERE a."deletedAt" IS NULL
             AND a."nextReminderNotificationAt" IS NOT NULL
             AND a."nextReminderNotificationAt" < $1
           ORDER BY a."nextReminderNotificationAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let alert_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let enable_reminders: bool = row.try_get("enableReminders").unwrap_or(true);
        let is_resolved: bool = row.try_get("isResolved").unwrap_or(false);
        let is_acknowledged: bool = row.try_get("isAcknowledged").unwrap_or(false);

        let rule_row: Option<(i32, String)> = sqlx::query_as(
            r#"SELECT "reminderIntervalInMinutes", "stopRemindersOnState"
               FROM "AlertReminderRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
               ORDER BY "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten();

        let should_stop = !enable_reminders
            || is_resolved
            || rule_row.as_ref().is_some_and(|(_, stop)| {
                stop.eq_ignore_ascii_case("Acknowledged") && is_acknowledged
            });

        let next_reminder_at = if should_stop {
            None
        } else {
            rule_row
                .map(|(mins, _)| mins)
                .filter(|&m| m > 0)
                .map(|m| now + ChronoDuration::minutes(i64::from(m)))
        };

        let updated = sqlx::query(
            r#"UPDATE "Alert"
               SET "nextReminderNotificationAt" = $2,
                   "reminderNotificationSentCount" = CASE WHEN $3 THEN COALESCE("reminderNotificationSentCount", 0) ELSE COALESCE("reminderNotificationSentCount", 0) + 1 END,
                   "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "nextReminderNotificationAt" IS NOT NULL
                 AND "nextReminderNotificationAt" < $4"#,
        )
        .bind(alert_id)
        .bind(next_reminder_at)
        .bind(should_stop)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if updated.rows_affected() == 0 {
            continue;
        }
        processed = processed.saturating_add(1);
        if should_stop {
            continue;
        }

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "AlertOwnerUser",
            "AlertOwnerTeam",
            "alertId",
            alert_id,
            true,
        )
        .await
        .map_err(failed)?;
        if owners.is_empty() {
            continue;
        }

        let title: String = row.try_get("title").unwrap_or_default();
        let description: String = row
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .unwrap_or_default();
        let alert_num: Option<i32> = row.try_get("alertNumber").ok().flatten();
        let number_label: String = row
            .try_get::<Option<String>, _>("alertNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| alert_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));
        let state_name: String = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Open".to_string());
        let state_color: String = row
            .try_get::<Option<String>, _>("stateColor")
            .ok()
            .flatten()
            .unwrap_or_else(|| "#ef4444".to_string());
        let sev_name: String = row
            .try_get::<Option<String>, _>("sevName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Unspecified".to_string());
        let sev_color: String = row
            .try_get::<Option<String>, _>("sevColor")
            .ok()
            .flatten()
            .unwrap_or_else(|| "#ef4444".to_string());
        let monitor_name: String = row
            .try_get::<Option<String>, _>("monitorName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "None".to_string());
        let created_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten()
            .unwrap_or(now);
        let open_duration = format_open_duration((now - created_at).num_seconds());
        let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
        let subject = format!("[Reminder] Alert {number_label} ({title}) is still open");

        let mut sent_owners = 0usize;
        for &uid in &owners {
            let mut vars = Map::new();
            vars.insert("alertTitle".to_string(), Value::String(title.clone()));
            vars.insert(
                "alertNumber".to_string(),
                Value::String(number_label.clone()),
            );
            vars.insert(
                "alertDescription".to_string(),
                Value::String(description.clone()),
            );
            vars.insert(
                "currentState".to_string(),
                Value::String(state_name.clone()),
            );
            vars.insert(
                "currentStateColor".to_string(),
                Value::String(state_color.clone()),
            );
            vars.insert(
                "currentStateTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert("alertSeverity".to_string(), Value::String(sev_name.clone()));
            vars.insert(
                "alertSeverityColor".to_string(),
                Value::String(sev_color.clone()),
            );
            vars.insert(
                "alertSeverityTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "resourcesAffected".to_string(),
                Value::String(monitor_name.clone()),
            );
            vars.insert(
                "createdAt".to_string(),
                Value::String(created_at.to_rfc3339()),
            );
            vars.insert(
                "openDuration".to_string(),
                Value::String(open_duration.clone()),
            );
            vars.insert(
                "alertViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            if !is_project_owners {
                vars.insert("isOwner".to_string(), Value::String("true".to_string()));
            }

            let req = SendUserNotificationRequest {
                project_id,
                user_id: uid,
                event_type: EVENT_ALERT_REMINDER.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("AlertOwnerUnresolvedReminder.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: format!("OneUptime Reminder: Alert {number_label} ({title}) has been open for {open_duration}."),
                call_message: format!("Reminder from OneUptime. Alert {number_label}, {title}, is still open."),
                push_title: subject.clone(),
                push_body: format!("Open for {open_duration}"),
                push_url: Some(view_link.clone()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(project_id),
                    user_id: Some(uid),
                    alert_id: Some(alert_id),
                    ..NotificationAbout::default()
                },
            };
            match notif_service.send_user_notification(&req).await {
                Ok(_) => sent_owners += 1,
                Err(err) => {
                    tracing::warn!(
                        alert_id = %alert_id,
                        user_id = %uid,
                        error = %err,
                        "Failed to send alert unresolved reminder notification"
                    );
                }
            }
        }

        if sent_owners > 0 {
            let feed_msg = format!(
                "Unresolved reminder sent to {sent_owners} owner(s) for alert {number_label}."
            );
            write_alert_owner_feed(&deps.pool, project_id, alert_id, &feed_msg, now).await;
        }
    }

    Ok(processed)
}

/// Sends `ScheduledMaintenanceOwnerUnresolvedReminder.hbs` for due incomplete
/// maintenance events and schedules the next recurring reminder.
async fn send_scheduled_maintenance_unresolved_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT sm."_id", sm."projectId", sm."title", sm."description",
                  sm."scheduledMaintenanceNumber", sm."scheduledMaintenanceNumberWithPrefix",
                  sm."startsAt", sm."createdAt",
                  COALESCE(sm."enableReminders", TRUE) AS "enableReminders",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  COALESCE(st."isEndedState", FALSE) AS "isEnded",
                  COALESCE(st."isResolvedState", FALSE) AS "isResolved"
           FROM "ScheduledMaintenance" sm
           LEFT JOIN "ScheduledMaintenanceState" st
             ON st."_id" = sm."currentScheduledMaintenanceStateId" AND st."deletedAt" IS NULL
           WHERE sm."deletedAt" IS NULL
             AND sm."nextReminderNotificationAt" IS NOT NULL
             AND sm."nextReminderNotificationAt" < $1
           ORDER BY sm."nextReminderNotificationAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let sm_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let enable_reminders: bool = row.try_get("enableReminders").unwrap_or(true);
        let is_ended: bool = row.try_get("isEnded").unwrap_or(false);
        let is_resolved: bool = row.try_get("isResolved").unwrap_or(false);
        let should_stop = !enable_reminders || is_ended || is_resolved;

        let interval_mins: Option<i32> = sqlx::query_scalar(
            r#"SELECT "reminderIntervalInMinutes"
               FROM "ScheduledMaintenanceReminderRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
               ORDER BY "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten();

        let next_reminder_at = if should_stop {
            None
        } else {
            interval_mins
                .filter(|&m| m > 0)
                .map(|m| now + ChronoDuration::minutes(i64::from(m)))
        };

        let updated = sqlx::query(
            r#"UPDATE "ScheduledMaintenance"
               SET "nextReminderNotificationAt" = $2,
                   "reminderNotificationSentCount" = CASE WHEN $3 THEN COALESCE("reminderNotificationSentCount", 0) ELSE COALESCE("reminderNotificationSentCount", 0) + 1 END,
                   "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "nextReminderNotificationAt" IS NOT NULL
                 AND "nextReminderNotificationAt" < $4"#,
        )
        .bind(sm_id)
        .bind(next_reminder_at)
        .bind(should_stop)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if updated.rows_affected() == 0 {
            continue;
        }
        processed = processed.saturating_add(1);
        if should_stop {
            continue;
        }

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "ScheduledMaintenanceOwnerUser",
            "ScheduledMaintenanceOwnerTeam",
            "scheduledMaintenanceId",
            sm_id,
            true,
        )
        .await
        .map_err(failed)?;
        if owners.is_empty() {
            continue;
        }

        let title: String = row.try_get("title").unwrap_or_default();
        let description: String = row
            .try_get::<Option<String>, _>("description")
            .ok()
            .flatten()
            .unwrap_or_default();
        let num: Option<i32> = row.try_get("scheduledMaintenanceNumber").ok().flatten();
        let number_label: String = row
            .try_get::<Option<String>, _>("scheduledMaintenanceNumberWithPrefix")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| num.map_or_else(|| "#".to_string(), |n| format!("#{n}")));
        let state_name: String = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Ongoing".to_string());
        let state_color: String = row
            .try_get::<Option<String>, _>("stateColor")
            .ok()
            .flatten()
            .unwrap_or_else(|| "#3b82f6".to_string());
        let opened_at: DateTime<Utc> = row
            .try_get::<Option<DateTime<Utc>>, _>("startsAt")
            .ok()
            .flatten()
            .or_else(|| {
                row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                    .ok()
                    .flatten()
            })
            .unwrap_or(now);
        let open_duration = format_open_duration((now - opened_at).num_seconds());
        let view_link =
            format!("{base_url}/dashboard/{project_id}/scheduled-maintenance-events/{sm_id}");
        let subject =
            format!("[Reminder] Scheduled Maintenance {number_label} ({title}) is still open");

        for &uid in &owners {
            let mut vars = Map::new();
            vars.insert(
                "scheduledMaintenanceTitle".to_string(),
                Value::String(title.clone()),
            );
            vars.insert(
                "scheduledMaintenanceNumber".to_string(),
                Value::String(number_label.clone()),
            );
            vars.insert(
                "scheduledMaintenanceDescription".to_string(),
                Value::String(description.clone()),
            );
            vars.insert(
                "currentState".to_string(),
                Value::String(state_name.clone()),
            );
            vars.insert(
                "currentStateColor".to_string(),
                Value::String(state_color.clone()),
            );
            vars.insert(
                "currentStateTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "resourcesAffected".to_string(),
                Value::String("None".to_string()),
            );
            vars.insert(
                "openedAt".to_string(),
                Value::String(opened_at.to_rfc3339()),
            );
            vars.insert(
                "openDuration".to_string(),
                Value::String(open_duration.clone()),
            );
            vars.insert(
                "scheduledMaintenanceViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            if !is_project_owners {
                vars.insert("isOwner".to_string(), Value::String("true".to_string()));
            }

            let req = SendUserNotificationRequest {
                project_id,
                user_id: uid,
                event_type: EVENT_SCHEDULED_MAINTENANCE_REMINDER.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("ScheduledMaintenanceOwnerUnresolvedReminder.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: format!("OneUptime Reminder: Scheduled Maintenance {number_label} ({title}) is still open."),
                call_message: format!("Reminder from OneUptime. Scheduled Maintenance {number_label}, {title}, is still open."),
                push_title: subject.clone(),
                push_body: format!("Open for {open_duration}"),
                push_url: Some(view_link.clone()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(project_id),
                    user_id: Some(uid),
                    scheduled_maintenance_id: Some(sm_id),
                    ..NotificationAbout::default()
                },
            };
            if let Err(err) = notif_service.send_user_notification(&req).await {
                tracing::warn!(
                    scheduled_maintenance_id = %sm_id,
                    user_id = %uid,
                    error = %err,
                    "Failed to send scheduled maintenance unresolved reminder notification"
                );
            }
        }
    }

    Ok(processed)
}
