//! Settling the notifications that say Sending and that nobody sends any more: those of test
//! pages, which are sent once, and what is left of the others after the day they are tried
//! ([`super::send_again`]).

use super::send_again::TRIED_FOR_HOURS;
use super::*;
use ou_runtime::job_failures::one_failed;

/// How long a notification of a test page may say Sending before the stuck check settles it
/// (`STUCK_NOTIFICATION_AFTER_MINUTES`).
pub const STUCK_NOTIFICATION_AFTER_MINUTES: i64 = STUCK_TIMELINE_MINUTES;

/// After how many hours the check settles every other notification that says Sending: by then
/// whoever sends them again has ended them, unless it did not run.
const LEFT_BEHIND_AFTER_HOURS: i64 = TRIED_FOR_HOURS as i64 + 1;

/// How far back the check reads through the records' service: a notification written before is
/// settled straight to the table (`STUCK_NOTIFICATION_LOOK_BACK_HOURS`).
pub const STUCK_NOTIFICATION_LOOK_BACK_HOURS: i64 = LEFT_BEHIND_AFTER_HOURS + 1;

/// The most notifications one run settles through the records' service
/// (`MAX_STUCK_NOTIFICATIONS_PER_RUN`).
pub const MAX_STUCK_NOTIFICATIONS_PER_RUN: i64 = 500;

/// How many notifications written before the look-back one statement settles
/// (`MAX_SETTLED_BEFORE_THE_CHECK_PER_STATEMENT`).
pub const MAX_SETTLED_BEFORE_THE_CHECK_PER_STATEMENT: i64 = 1000;

/// How many times a write reads the notification again when it changed under it
/// (`MAX_NOTIFICATION_WRITE_ATTEMPTS`).
const MAX_NOTIFICATION_WRITE_ATTEMPTS: usize = 3;

/// What settling the notifications of the look-back came to (`StuckNotificationCheckSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StuckNotificationCheckSummary {
    /// Read as still Sending past the limit.
    pub found: u64,
    /// Written as not sent.
    pub settled: u64,
    /// Not written, as something else landed first: a result, an acknowledgement.
    pub moved_on: u64,
    /// Could not be read or written.
    pub failed: u64,
}

/// What settling the notifications written before the look-back came to
/// (`NotificationsSettledBeforeTheCheckSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SettledBeforeTheCheckSummary {
    /// Read as still Sending, written before the look-back.
    pub found: u64,
    /// Written as not sent.
    pub settled: u64,
    /// How many statements it took.
    pub statements: u64,
}

/// What one run of the stuck check came to (`StuckNotificationCheckRunSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StuckNotificationCheckRun {
    /// Written within the look-back: settled through the records' service.
    pub within_the_look_back: StuckNotificationCheckSummary,
    /// Written before it: settled straight to the table.
    pub before_the_look_back: SettledBeforeTheCheckSummary,
}

impl StuckNotificationCheckRun {
    /// Every notification the run settled.
    pub fn settled(&self) -> u64 {
        self.within_the_look_back
            .settled
            .saturating_add(self.before_the_look_back.settled)
    }
}

/// Writes `status` and `status_message` on the notification `id` while it still has one of
/// `from`, at the version read, through the records' service as OneUptime - so its hooks tell
/// the record's feed, the step's channel list and the run's chat message
/// (`writeNotificationStatusWhileStill`). Whether it was written: false when the notification
/// is gone, says something else, or kept changing under every try.
pub async fn write_notification_status_while_still(
    service: &PgService,
    id: Uuid,
    from: &[&str],
    status: &str,
    status_message: &str,
) -> Result<bool, DomainError> {
    let table = ou_db_pg::find_table("UserOnCallLogTimeline").ok_or_else(|| {
        DomainError::Internal("The schema has no table UserOnCallLogTimeline.".to_string())
    })?;
    let root = InteractionProps::root();
    let mut select = Map::new();
    for column in ["_id", "status", "version"] {
        select.insert(column.to_string(), Value::Bool(true));
    }
    let mut data = Map::new();
    data.insert("status".to_string(), json!(status));
    data.insert(
        "statusMessage".to_string(),
        json!(status_message.chars().take(500).collect::<String>()),
    );
    for _ in 0..MAX_NOTIFICATION_WRITE_ATTEMPTS {
        let Some(notification) = service
            .find_one_by_id(table, id, Some(&select), &root)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?
        else {
            return Ok(false);
        };
        let Some(current) = notification.get("status").and_then(Value::as_str) else {
            return Ok(false);
        };
        if !from.contains(&current) {
            return Ok(false);
        }
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(id.to_string()));
        query.insert("status".to_string(), json!(current));
        if let Some(version) = notification.get("version").and_then(Value::as_i64) {
            query.insert("version".to_string(), json!(version));
        }
        let written = service
            .update_one_by(table, query, data.clone(), &root)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;
        if written > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Settles the notifications that say Sending and that nobody sends any more, those written
/// within the look-back (`settleStuckNotifications`): a test page's fifteen minutes after it was
/// written, another once the day it is tried is over. The oldest first, at most 500 a run, each as
/// Error with the check's verdict - over Sending only, at the version read, so a result or an
/// acknowledgement landing meanwhile stays - through the records' service, whose hooks tell
/// the record's feed that the page could not be sent, the step's channel list and the run's
/// chat message. Never fails for one notification: it is logged and tried again by the next
/// run. A failure to read them fails.
pub async fn settle_stuck_notifications(
    service: &PgService,
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<StuckNotificationCheckSummary, DomainError> {
    let stuck_before = now - ChronoDuration::minutes(STUCK_NOTIFICATION_AFTER_MINUTES);
    let look_back_from = now - ChronoDuration::hours(STUCK_NOTIFICATION_LOOK_BACK_HOURS);
    let stuck: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "UserOnCallLogTimeline"
           WHERE "status" = 'Sending' AND "deletedAt" IS NULL
             AND "createdAt" >= $1 AND "createdAt" <= $2
             AND ("userNotificationEventType" = 'Test Page' OR "createdAt" <= $4)
           ORDER BY "createdAt" ASC
           LIMIT $3"#,
    )
    .bind(look_back_from)
    .bind(stuck_before)
    .bind(MAX_STUCK_NOTIFICATIONS_PER_RUN)
    .bind(now - ChronoDuration::hours(LEFT_BEHIND_AFTER_HOURS))
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;
    let mut summary = StuckNotificationCheckSummary {
        found: stuck.len() as u64,
        ..StuckNotificationCheckSummary::default()
    };
    for id in stuck {
        match write_notification_status_while_still(
            service,
            id,
            &["Sending"],
            "Error",
            STUCK_NOTIFICATION_STATUS_MESSAGE,
        )
        .await
        {
            Ok(true) => summary.settled += 1,
            Ok(false) => summary.moved_on += 1,
            Err(err) => {
                summary.failed += 1;
                tracing::error!(
                    "On-call notification {id}: could not settle it as not sent: {err}"
                );
                one_failed("on-call notifications", &err);
            }
        }
    }
    if summary.found > 0 {
        tracing::info!(
            "Stuck on-call notifications: {} still Sending that nobody sends any more, {} settled as not sent, {} moved on meanwhile, {} failed.",
            summary.found,
            summary.settled,
            summary.moved_on,
            summary.failed
        );
    }
    Ok(summary)
}

/// Settles every notification still Sending that was written before the check's look-back
/// (`settleNotificationsStuckBeforeTheCheck`): Error with the check's verdict, the oldest
/// first, 1000 a statement, straight to the table with no hooks - their pages are long over,
/// and the hooks would tell the record's feed and edit the run's chat message about each of
/// them now. Over Sending only, in the same statement, with the version moved on. Idempotent.
pub async fn settle_notifications_stuck_before_the_check(
    pool: &PgPool,
    now: DateTime<Utc>,
    per_statement: i64,
) -> Result<SettledBeforeTheCheckSummary, DomainError> {
    let written_before = now - ChronoDuration::hours(STUCK_NOTIFICATION_LOOK_BACK_HOURS);
    let per_statement = per_statement.max(1);
    let mut summary = SettledBeforeTheCheckSummary::default();
    loop {
        let (found, settled): (i64, i64) = sqlx::query_as(
            r#"WITH "page" AS (
                   SELECT "_id" FROM "UserOnCallLogTimeline"
                   WHERE "status" = 'Sending' AND "deletedAt" IS NULL AND "createdAt" < $1
                   ORDER BY "createdAt" ASC
                   LIMIT $2
               ), "settled" AS (
                   UPDATE "UserOnCallLogTimeline" AS "notification"
                   SET "status" = 'Error', "statusMessage" = $3,
                       "version" = "notification"."version" + 1, "updatedAt" = now()
                   FROM "page"
                   WHERE "notification"."_id" = "page"."_id"
                     AND "notification"."status" = 'Sending'
                     AND "notification"."deletedAt" IS NULL
                     AND "notification"."createdAt" < $1
                   RETURNING "notification"."_id"
               )
               SELECT (SELECT COUNT(*) FROM "page"), (SELECT COUNT(*) FROM "settled")"#,
        )
        .bind(written_before)
        .bind(per_statement)
        .bind(STUCK_NOTIFICATION_STATUS_MESSAGE)
        .fetch_one(pool)
        .await
        .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;
        summary.statements += 1;
        summary.found += u64::try_from(found).unwrap_or(0);
        summary.settled += u64::try_from(settled).unwrap_or(0);
        // A page that was not full was the last; one that settled none ends the walk.
        if found < per_statement || settled == 0 {
            break;
        }
    }
    if summary.found > 0 {
        tracing::info!(
            "On-call notifications still Sending more than {STUCK_NOTIFICATION_LOOK_BACK_HOURS} hours after they were written: {} found, {} settled as not sent.",
            summary.found,
            summary.settled
        );
    }
    Ok(summary)
}

/// One run of `UserOnCallLogTimeline:SettleStuckNotifications` (`runStuckNotificationCheck`):
/// the notifications still Sending past fifteen minutes written within the look-back, through
/// the records' service, then those written before it, straight to the table - both as of
/// `now`, so every notification still Sending fifteen minutes after it was written is settled
/// by one or the other. One failing never keeps the other from running: each is tried, a
/// failure is logged, and the run then fails with the first failure.
pub async fn run_stuck_notification_check(
    service: &PgService,
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<StuckNotificationCheckRun, DomainError> {
    let within = settle_stuck_notifications(service, pool, now).await;
    if let Err(err) = &within {
        tracing::error!(
            "Stuck on-call notifications: could not settle those written in the last {STUCK_NOTIFICATION_LOOK_BACK_HOURS} hours: {err}"
        );
        one_failed("on-call notifications", &err);
    }
    let before = settle_notifications_stuck_before_the_check(
        pool,
        now,
        MAX_SETTLED_BEFORE_THE_CHECK_PER_STATEMENT,
    )
    .await;
    if let Err(err) = &before {
        tracing::error!(
            "Stuck on-call notifications: could not settle those written more than {STUCK_NOTIFICATION_LOOK_BACK_HOURS} hours ago: {err}"
        );
        one_failed("on-call notifications", &err);
    }
    Ok(StuckNotificationCheckRun {
        within_the_look_back: within?,
        before_the_look_back: before?,
    })
}
