//! Production executors for `StatusPage`, `Announcement`, and remaining
//! `ScheduledMaintenance` jobs (3 domains, 11 jobs; `ChangeStateToOngoing`
//! and `ChangeStateToEnded` remain in `executors::scheduled_maintenance`).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::status_page_subscribers::{
    remove_old_sendings, run_subscriber_notification_job,
    send_scheduled_maintenance_subscriber_reminders, send_status_page_reports,
    SubscriberNotificationJobKind,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::external_calendars::{ExternalCalendarReader, LinkAccess, LinkSecrets};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const MAX_STUCK_PER_TABLE: i64 = 100;
/// `SubscriberNotificationTiming.STUCK_AFTER_IN_MS` (`JOB_TIMEOUT_IN_MS` 30m + 10m = 40 minutes).
const SUBSCRIBER_STUCK_AFTER_MINUTES: i64 = 40;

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
                return Err(HandlerError::Failed(
                    "ScheduledMaintenance:ScheduleRecurringEvents is run by ou_domain_incidents, which this process did not register."
                        .to_string(),
                ));
            }
            "ScheduledMaintenance:RefreshExternalCalendars" => {
                refresh_external_calendars(&self.deps, &ctx.deadline).await?
            }
            "ScheduledMaintenance:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
                )
                .await?
            }
            "ScheduledMaintenance:SendSubscriberRemindersOnEventScheduled" => {
                send_scheduled_maintenance_subscriber_reminders(&self.deps, &ctx.deadline).await?
            }
            "ScheduledMaintenancePublicNote:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::ScheduledMaintenanceNoteCreated,
                )
                .await?
            }
            "ScheduledMaintenancePublicNote:SendUpdateNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::ScheduledMaintenanceNoteUpdated,
                )
                .await?
            }
            "ScheduledMaintenanceStateTimeline:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged,
                )
                .await?
            }
            "Announcement:SendNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::AnnouncementCreated,
                )
                .await?
            }
            "Announcement:SendUpdateNotificationToSubscribers" => {
                run_subscriber_notification_job(
                    &self.deps,
                    &ctx.deadline,
                    SubscriberNotificationJobKind::AnnouncementUpdated,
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

/// Reads the calendars drawn on the projects' maintenance calendars that are due
/// ([`ExternalCalendarReader`], which Read now asks as well).
async fn refresh_external_calendars(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let secrets = LinkSecrets::from_env(&deps.env);
    let access = LinkAccess::from_env(&deps.env, deps.billing_enabled);
    ExternalCalendarReader::new(deps.pool.clone(), secrets, access)
        .read_due_calendars(deadline)
        .await
        .map_err(failed)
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
/// Marks the notifications as failed that a server of an earlier release began to send and never
/// finished. The others are not stuck however long they take: the next run goes on with them.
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
               FROM "{table}" it
               WHERE "deletedAt" IS NULL
                 AND "{status}" = 'InProgress'
                 AND {time_predicate}
                 AND NOT EXISTS (
                     SELECT 1 FROM public."ou_subscriber_sendings" kept
                     WHERE kept."record_table" = '{table}' AND kept."status_column" = '{status}'
                       AND kept."record_id" = it."_id" AND kept."ended_at" IS NULL)
               ORDER BY "_id" ASC
               LIMIT $2"#,
            table = spec.table,
            status = spec.status_col,
        );

        let rows = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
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
            let res = sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                .bind(id)
                .bind(version)
                .bind(msg)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
            failed_count = failed_count.saturating_add(res.rows_affected());
        }
    }

    remove_old_sendings(&deps.pool).await.map_err(failed)?;
    Ok(failed_count)
}

#[cfg(test)]
mod stuck_columns_tests {
    use super::STUCK_COLUMNS;
    use std::collections::BTreeSet;

    /// Every `subscriberNotificationStatus*` column in the Postgres schema is swept by
    /// `STUCK_COLUMNS`, and every column `STUCK_COLUMNS` names exists on its table.
    #[test]
    fn stuck_columns_covers_every_subscriber_notification_status_column() {
        let mut schema_status_cols: BTreeSet<(&str, &str)> = BTreeSet::new();
        let mut schema_all_cols: BTreeSet<(&str, &str)> = BTreeSet::new();
        for table in ou_schema_ir::pg_tables() {
            for col in table.columns() {
                schema_all_cols.insert((table.table_name, col.name));
                if col.name.starts_with("subscriberNotificationStatus")
                    && !col.name.contains("Message")
                {
                    schema_status_cols.insert((table.table_name, col.name));
                }
            }
        }
        let listed: BTreeSet<(&str, &str)> = STUCK_COLUMNS
            .iter()
            .map(|spec| (spec.table, spec.status_col))
            .collect();
        assert_eq!(listed, schema_status_cols);
        for spec in &STUCK_COLUMNS {
            assert!(
                schema_all_cols.contains(&(spec.table, spec.message_col)),
                "missing message column {}.{}",
                spec.table,
                spec.message_col
            );
            if let Some(claimed) = spec.claimed_at_col {
                assert!(
                    schema_all_cols.contains(&(spec.table, claimed)),
                    "missing claimed_at column {}.{}",
                    spec.table,
                    claimed
                );
            }
        }
    }
}
