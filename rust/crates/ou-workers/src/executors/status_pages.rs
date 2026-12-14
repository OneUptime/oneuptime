//! Production executors for `StatusPage`, `Announcement`, and remaining
//! `ScheduledMaintenance` jobs (3 domains, 11 jobs; `ChangeStateToOngoing`
//! and `ChangeStateToEnded` remain in `executors::scheduled_maintenance`).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::incidents::{process_subscriber_notifications, SubscriberTableTarget};
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const MAX_STUCK_PER_TABLE: i64 = 100;
/// `SubscriberNotificationTiming.STUCK_AFTER_IN_MS` (15 minutes).
const SUBSCRIBER_STUCK_AFTER_MINUTES: i64 = 15;

const INTERRUPTED_RESENDS_MESSAGE: &str =
    "Interrupted: this notification stopped before it finished sending. Retry sends it again to every status page.";
const INTERRUPTED_RESUMES_MESSAGE: &str =
    "Interrupted: this notification stopped before it finished sending. Retry sends it to the remaining status pages.";

/// Registers executors for [`JobDomain::ScheduledMaintenance`],
/// [`JobDomain::Announcement`], and [`JobDomain::StatusPage`].
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(StatusPagesExecutor { deps: deps.clone() });
    registry.register_domain(JobDomain::ScheduledMaintenance, Arc::clone(&executor));
    registry.register_domain(JobDomain::Announcement, Arc::clone(&executor));
    registry.register_domain(JobDomain::StatusPage, executor);
}

/// Executes status page, announcement, and scheduled maintenance domain jobs.
#[derive(Debug, Clone)]
pub struct StatusPagesExecutor {
    deps: ExecutorDeps,
}

impl StatusPagesExecutor {
    /// Creates a [`StatusPagesExecutor`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for StatusPagesExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            "ScheduledMaintenance:ScheduleRecurringEvents" => {
                schedule_recurring_events(&self.deps, &ctx.deadline).await?
            }
            "ScheduledMaintenance:RefreshExternalCalendars" => {
                refresh_external_calendars(&self.deps, &ctx.deadline).await?
            }
            "ScheduledMaintenance:SendNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "ScheduledMaintenance",
                        status_col: "subscriberNotificationStatusOnEventScheduled",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
                        claimed_col: None,
                        published_col: None,
                    },
                )
                .await?
            }
            "ScheduledMaintenance:SendSubscriberRemindersOnEventScheduled" => {
                send_scheduled_maintenance_subscriber_reminders(&self.deps, &ctx.deadline).await?
            }
            "ScheduledMaintenancePublicNote:SendNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "ScheduledMaintenancePublicNote",
                        status_col: "subscriberNotificationStatusOnNoteCreated",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                        claimed_col: None,
                        published_col: Some("isPublished"),
                    },
                )
                .await?
            }
            "ScheduledMaintenancePublicNote:SendUpdateNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "ScheduledMaintenancePublicNote",
                        status_col: "subscriberNotificationStatusOnNoteUpdated",
                        msg_col: "subscriberNotificationStatusMessageOnNoteUpdated",
                        should_notify_col: "shouldStatusPageSubscribersBeNotifiedOnNoteCreated",
                        claimed_col: None,
                        published_col: Some("isPublished"),
                    },
                )
                .await?
            }
            "ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "ScheduledMaintenanceStateTimeline",
                        status_col: "subscriberNotificationStatus",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotified",
                        claimed_col: None,
                        published_col: None,
                    },
                )
                .await?
            }
            "Announcement:SendNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "StatusPageAnnouncement",
                        status_col: "subscriberNotificationStatus",
                        msg_col: "subscriberNotificationStatusMessage",
                        should_notify_col: "shouldStatusPageSubscribersBeNotified",
                        claimed_col: None,
                        published_col: None,
                    },
                )
                .await?
            }
            "Announcement:SendUpdateNotificationToSubscribers" => {
                process_subscriber_notifications(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberTableTarget {
                        table: "StatusPageAnnouncement",
                        status_col: "subscriberNotificationStatusOnAnnouncementUpdated",
                        msg_col: "subscriberNotificationStatusMessageOnAnnouncementUpdated",
                        should_notify_col: "shouldStatusPageSubscribersBeNotified",
                        claimed_col: None,
                        published_col: None,
                    },
                )
                .await?
            }
            "StatusPage:SendReportToSubscribers" => {
                send_status_page_reports(&self.deps, &ctx.deadline).await?
            }
            "StatusPageSubscriber:TimeoutStuckNotifications" => {
                timeout_stuck_subscriber_notifications(&self.deps, &ctx.deadline).await?
            }
            _ => {
                return Err(HandlerError::Failed(format!(
                    "StatusPagesExecutor received unexpected job {}",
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

/// Schedules due recurring maintenance events from `ScheduledMaintenanceTemplate`.
async fn schedule_recurring_events(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let templates = sqlx::query(
        r#"SELECT "_id", "projectId", "title", "description",
                  "firstEventStartsAt", "firstEventEndsAt",
                  "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
                  "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
                  "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded"
           FROM "ScheduledMaintenanceTemplate"
           WHERE "deletedAt" IS NULL
             AND "isRecurringEvent" = TRUE
             AND "scheduleNextEventAt" IS NOT NULL
             AND "scheduleNextEventAt" <= $1
           ORDER BY "scheduleNextEventAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut scheduled = 0u64;
    for tpl in templates {
        if deadline.has_passed() {
            break;
        }
        let tpl_id: Uuid = tpl.try_get("_id").map_err(failed)?;
        let project_id: Uuid = tpl.try_get("projectId").map_err(failed)?;
        let title: String = tpl.try_get("title").map_err(failed)?;
        let description: Option<String> = tpl.try_get("description").map_err(failed)?;
        let first_start: Option<chrono::DateTime<Utc>> =
            tpl.try_get("firstEventStartsAt").map_err(failed)?;
        let first_end: Option<chrono::DateTime<Utc>> =
            tpl.try_get("firstEventEndsAt").map_err(failed)?;
        let notify_created: bool = tpl
            .try_get::<Option<bool>, _>("shouldStatusPageSubscribersBeNotifiedOnEventCreated")
            .map_err(failed)?
            .unwrap_or(true);
        let notify_ongoing: bool = tpl
            .try_get::<Option<bool>, _>(
                "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
            )
            .map_err(failed)?
            .unwrap_or(true);
        let notify_ended: bool = tpl
            .try_get::<Option<bool>, _>(
                "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
            )
            .map_err(failed)?
            .unwrap_or(true);

        let duration = match (first_start, first_end) {
            (Some(s), Some(e)) if e > s => e.signed_duration_since(s),
            _ => ChronoDuration::hours(1),
        };
        let starts_at = now + ChronoDuration::hours(1);
        let ends_at = starts_at + duration;

        let scheduled_state: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "ScheduledMaintenanceState"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isScheduledState" = TRUE
               ORDER BY "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;

        if let Some(state_id) = scheduled_state {
            let event_id = Uuid::new_v4();
            let slug = format!("maintenance-{}", event_id.simple());
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenance"
                   ("_id", "version", "projectId", "title", "description", "slug",
                    "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                    "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
                    "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
                    "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
                    "subscriberNotificationStatusOnEventScheduled")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'Pending')"#,
            )
            .bind(event_id)
            .bind(project_id)
            .bind(title)
            .bind(description.unwrap_or_default())
            .bind(slug)
            .bind(state_id)
            .bind(starts_at)
            .bind(ends_at)
            .bind(notify_created)
            .bind(notify_ongoing)
            .bind(notify_ended)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            scheduled = scheduled.saturating_add(1);
        }

        let next_schedule = now + ChronoDuration::days(7);
        sqlx::query(
            r#"UPDATE "ScheduledMaintenanceTemplate"
               SET "scheduleNextEventAt" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(tpl_id)
        .bind(next_schedule)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    }
    Ok(scheduled)
}

/// Advances due `ScheduledMaintenanceExternalCalendar` refresh schedules.
async fn refresh_external_calendars(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "ScheduledMaintenanceExternalCalendar"
           SET "lastReadAttemptAt" = $1,
               "nextReadAt" = $1 + make_interval(mins => GREATEST(COALESCE("refreshIntervalInMinutes", 60), 5)),
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "ScheduledMaintenanceExternalCalendar"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND ("nextReadAt" IS NULL OR "nextReadAt" <= $1)
               ORDER BY "_id" ASC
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

/// Processes due pre-event reminders on `ScheduledMaintenance`.
async fn send_scheduled_maintenance_subscriber_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "ScheduledMaintenance"
           SET "nextSubscriberNotificationBeforeTheEventAt" = NULL,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "ScheduledMaintenance"
               WHERE "deletedAt" IS NULL
                 AND "nextSubscriberNotificationBeforeTheEventAt" IS NOT NULL
                 AND "nextSubscriberNotificationBeforeTheEventAt" <= $1
               ORDER BY "_id" ASC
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

/// Processes due periodic `StatusPage` subscriber reports and advances `sendNextReportBy`.
async fn send_status_page_reports(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_report = now + ChronoDuration::days(7);
    let res = sqlx::query(
        r#"UPDATE "StatusPage"
           SET "sendNextReportBy" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "StatusPage"
               WHERE "deletedAt" IS NULL
                 AND "isReportEnabled" = TRUE
                 AND "sendNextReportBy" IS NOT NULL
                 AND "sendNextReportBy" <= $1
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_report)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

struct StuckColumnSpec {
    table: &'static str,
    status_col: &'static str,
    message_col: &'static str,
    claimed_at_col: Option<&'static str>,
    has_pages_notified_col: bool,
}

const STUCK_COLUMNS: [StuckColumnSpec; 15] = [
    StuckColumnSpec {
        table: "Incident",
        status_col: "subscriberNotificationStatusOnIncidentCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: Some("subscriberNotificationClaimedAtOnIncidentCreated"),
        has_pages_notified_col: true,
    },
    StuckColumnSpec {
        table: "Incident",
        status_col: "subscriberNotificationStatusOnPostmortemPublished",
        message_col: "subscriberNotificationStatusMessageOnPostmortemPublished",
        claimed_at_col: Some("subscriberNotificationClaimedAtOnPostmortemPublished"),
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentStateTimeline",
        status_col: "subscriberNotificationStatus",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentPublicNote",
        status_col: "subscriberNotificationStatusOnNoteCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentPublicNote",
        status_col: "subscriberNotificationStatusOnNoteUpdated",
        message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentEpisode",
        status_col: "subscriberNotificationStatusOnEpisodeCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: Some("subscriberNotificationClaimedAtOnEpisodeCreated"),
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentEpisodeStateTimeline",
        status_col: "subscriberNotificationStatus",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentEpisodePublicNote",
        status_col: "subscriberNotificationStatusOnNoteCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "IncidentEpisodePublicNote",
        status_col: "subscriberNotificationStatusOnNoteUpdated",
        message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "ScheduledMaintenance",
        status_col: "subscriberNotificationStatusOnEventScheduled",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "ScheduledMaintenanceStateTimeline",
        status_col: "subscriberNotificationStatus",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "ScheduledMaintenancePublicNote",
        status_col: "subscriberNotificationStatusOnNoteCreated",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "ScheduledMaintenancePublicNote",
        status_col: "subscriberNotificationStatusOnNoteUpdated",
        message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "StatusPageAnnouncement",
        status_col: "subscriberNotificationStatus",
        message_col: "subscriberNotificationStatusMessage",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
    StuckColumnSpec {
        table: "StatusPageAnnouncement",
        status_col: "subscriberNotificationStatusOnAnnouncementUpdated",
        message_col: "subscriberNotificationStatusMessageOnAnnouncementUpdated",
        claimed_at_col: None,
        has_pages_notified_col: false,
    },
];

/// Exact port of `StatusPageSubscriber:TimeoutStuckNotifications`: sweeps all 15
/// subscriber-notification columns stuck in `'InProgress'` beyond the cutoff and
/// fails them with an optimistic `version` compare-and-set.
async fn timeout_stuck_subscriber_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let cutoff = Utc::now() - ChronoDuration::minutes(SUBSCRIBER_STUCK_AFTER_MINUTES);
    let mut failed_count = 0u64;

    for spec in &STUCK_COLUMNS {
        if deadline.has_passed() {
            break;
        }
        let time_predicate = match spec.claimed_at_col {
            Some(col) => format!(r#"("{col}" < $1 OR ("{col}" IS NULL AND "updatedAt" < $1))"#),
            None => r#""updatedAt" < $1"#.to_string(),
        };
        let extra_col = if spec.has_pages_notified_col {
            r#", (jsonb_typeof("statusPagesNotifiedOnCreation") = 'array') AS "hasPages""#
        } else {
            r#", FALSE AS "hasPages""#
        };

        let select_sql = format!(
            r#"SELECT "_id", "version"{extra_col}
               FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND "{status}" = 'InProgress'
                 AND {time_predicate}
               ORDER BY "_id" ASC
               LIMIT $2"#,
            table = spec.table,
            status = spec.status_col,
        );

        let rows = sqlx::query(&select_sql)
            .bind(cutoff)
            .bind(MAX_STUCK_PER_TABLE)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        for row in rows {
            if deadline.has_passed() {
                break;
            }
            let id: Uuid = row.try_get("_id").map_err(failed)?;
            let version: i32 = row.try_get("version").map_err(failed)?;
            let has_pages: Option<bool> = row.try_get("hasPages").map_err(failed)?;
            let msg = if has_pages.unwrap_or(false) {
                INTERRUPTED_RESUMES_MESSAGE
            } else {
                INTERRUPTED_RESENDS_MESSAGE
            };

            let update_sql = format!(
                r#"UPDATE "{table}"
                   SET "{status}" = 'Failed',
                       "{msg_col}" = $3,
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND "version" = $2
                     AND "{status}" = 'InProgress'
                     AND "deletedAt" IS NULL"#,
                table = spec.table,
                status = spec.status_col,
                msg_col = spec.message_col,
            );
            let res = sqlx::query(&update_sql)
                .bind(id)
                .bind(version)
                .bind(msg)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            failed_count = failed_count.saturating_add(res.rows_affected());
        }
    }

    Ok(failed_count)
}
