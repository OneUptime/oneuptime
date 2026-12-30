//! The reminders before a maintenance (`ScheduledMaintenance:SendSubscriberRemindersOnEventScheduled`):
//! the subscribers of its status pages hear of it again a while before it starts.
//!
//! A reminder that is due is begun ([`BegunNotice`]) as the event's date moves to its next one.
//! Until the maintenance starts, each run goes on with what the one before it could not send. What
//! is given up then is said in the event's feed.

use super::delivery::{deliver_event_to_subscribers, ChatClients};
use super::event_payload::load_event_payload;
use super::feed_text::{write_given_up_reminder, write_reminder_entry};
use super::pages::prepare_send;
use super::skip_reasons::reason_not_to_remind;
use super::{SubscriberNotificationJobKind, BATCH_LIMIT};
use crate::begun_notices::{BegunNotice, BegunNoticeKind};
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::ChannelDispatcher;
use chrono::{DateTime, Utc};
use ou_model_hooks::report_schedule::next_subscriber_notification_before_event;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;
use uuid::Uuid;

const KIND: BegunNoticeKind = BegunNoticeKind::MaintenanceReminder;

/// Whether the event `e` is in a state in which it goes on or is over: a built-in state says so
/// by its flag, one of the project's own by its place after such a state.
const HAS_STARTED: &str = r#"EXISTS (
    SELECT 1 FROM "ScheduledMaintenanceState" s
    JOIN "ScheduledMaintenanceState" b ON b."projectId" = s."projectId" AND b."deletedAt" IS NULL
     AND (b."isOngoingState" OR b."isEndedState" OR b."isResolvedState")
    WHERE s."_id" = e."currentScheduledMaintenanceStateId"
      AND NOT s."isScheduledState" AND s."order" >= b."order"
)"#;

/// Why a reminder is given up.
#[derive(Debug, Clone, Copy)]
enum GivenUp {
    Started,
    NextIsDue,
}

impl GivenUp {
    /// `is_with_some`: some of the subscribers were reminded.
    const fn sentence(self, is_with_some: bool) -> &'static str {
        match (self, is_with_some) {
            (Self::Started, false) => {
                "This scheduled maintenance started before its subscribers could be reminded."
            }
            (Self::Started, true) => {
                "This scheduled maintenance started before its other subscribers could be reminded."
            }
            (Self::NextIsDue, false) => "The next reminder was due before this one could be sent.",
            (Self::NextIsDue, true) => {
                "The next reminder was due before this one could be sent to the other subscribers."
            }
        }
    }
}

/// Job #11: `ScheduledMaintenance:SendSubscriberRemindersOnEventScheduled`. How many reminders
/// are over: sent, or given up.
pub async fn send_scheduled_maintenance_subscriber_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut problem = begin_due_reminders(deps, now).await.err();
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut processed = 0;
    while !deadline.has_passed() {
        let next = BegunNotice::next(&deps.pool, KIND, now).await;
        let Some(reminder) = next.map_err(failed)? else {
            break;
        };
        match remind_of_event(deps, &dispatcher, deadline, now, reminder).await {
            Ok(is_over) => processed += u64::from(is_over),
            // The next run goes on with it, and the others are not held back.
            Err(error) => problem = problem.or(Some(error)),
        }
    }
    problem.map_or(Ok(processed), Err)
}

/// Begins the reminders that are due. One that cannot be begun is due still, and the others are
/// not held back.
async fn begin_due_reminders(deps: &ExecutorDeps, now: DateTime<Utc>) -> Result<(), HandlerError> {
    let due = format!(
        r#"SELECT e."_id", e."projectId", e."startsAt",
                  e."sendSubscriberNotificationsOnBeforeTheEvent" AS "reminders",
                  e."nextSubscriberNotificationBeforeTheEventAt" AS "dueAt",
                  {HAS_STARTED} AS "hasStarted"
           FROM "ScheduledMaintenance" e
           WHERE e."deletedAt" IS NULL
             AND e."nextSubscriberNotificationBeforeTheEventAt" <= $1
           ORDER BY e."_id" ASC
           LIMIT $2"#
    );
    let due = sqlx::query(sqlx::AssertSqlSafe(due))
        .bind(now)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
    let mut problem = None;
    for row in &due {
        if let Err(error) = begin_reminder(deps, now, row).await {
            problem = problem.or(Some(failed(error)));
        }
    }
    problem.map_or(Ok(()), Err)
}

/// Begins the reminder that is due of one event, and sets when the next one is.
async fn begin_reminder(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    row: &PgRow,
) -> Result<(), sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    let project_id: Uuid = row.try_get("projectId")?;
    let starts_at: Option<DateTime<Utc>> = row.try_get("startsAt")?;
    let reminders: Option<Value> = row.try_get("reminders")?;
    let due_at: DateTime<Utc> = row.try_get("dueAt")?;
    let has_started: bool = row.try_get("hasStarted")?;
    let next_reminder = starts_at
        .filter(|_| !has_started)
        .and_then(|at| next_subscriber_notification_before_event(at, reminders.as_ref(), now));

    let mut transaction = deps.pool.begin().await?;
    let claimed = sqlx::query(
        r#"UPDATE "ScheduledMaintenance"
           SET "nextSubscriberNotificationBeforeTheEventAt" = $2,
               "updatedAt" = $1
           WHERE "_id" = $3
             AND "nextSubscriberNotificationBeforeTheEventAt" <= $1
             AND "deletedAt" IS NULL"#,
    )
    .bind(now)
    .bind(next_reminder)
    .bind(id)
    .execute(&mut *transaction)
    .await?;
    if claimed.rows_affected() == 0 {
        // Another run was first.
        return Ok(());
    }
    let given_up = BegunNotice::begin(&mut transaction, KIND, id, due_at, now).await?;
    transaction.commit().await?;
    let columns = ["nextSubscriberNotificationBeforeTheEventAt"];
    (deps.service)
        .announce_update("ScheduledMaintenance", &[id], &columns)
        .await;
    if let Some(before) = given_up {
        let is_with_some = before.is_with_some;
        let why = GivenUp::NextIsDue.sentence(is_with_some);
        write_given_up_reminder(deps, project_id, id, is_with_some, why).await;
    }
    Ok(())
}

/// Reminds the subscribers of one event who were not reminded yet. Whether the reminder is over:
/// all of them were, or it is given up.
async fn remind_of_event(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
    reminder: BegunNotice,
) -> Result<bool, HandlerError> {
    let kind = SubscriberNotificationJobKind::ScheduledMaintenanceCreated;
    let (pool, id) = (&deps.pool, reminder.about);
    let event = format!(
        r#"SELECT e."projectId", (e."startsAt" <= $2 OR {HAS_STARTED})
           FROM "ScheduledMaintenance" e WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#
    );
    let event: Option<(Uuid, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(event))
        .bind(id)
        .bind(now)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
    let Some((project_id, has_started)) = event else {
        reminder.finish(pool).await.map_err(failed)?;
        return Ok(true);
    };
    if has_started {
        let is_with_some = reminder.is_with_some;
        let why = GivenUp::Started.sentence(is_with_some);
        write_given_up_reminder(deps, project_id, id, is_with_some, why).await;
        reminder.finish(pool).await.map_err(failed)?;
        return Ok(true);
    }
    // All of it is read before anybody is told.
    let payload = load_event_payload(pool, kind, id, project_id, now).await;
    let Some(payload) = payload.map_err(failed)? else {
        let why = reason_not_to_remind(pool, id, now).await.map_err(failed)?;
        write_reminder_entry(deps, project_id, id, Err(why)).await;
        reminder.finish(pool).await.map_err(failed)?;
        return Ok(true);
    };
    let mut prepared = prepare_send(deps, kind, &payload).await.map_err(failed)?;
    prepared.begun = Some(reminder.clone());
    let chats = ChatClients::default();
    let record =
        deliver_event_to_subscribers(deps, dispatcher, kind, &payload, &prepared, chats, deadline)
            .await;
    let is_over = !record.is_cut_short();
    if is_over || record.has_messages() {
        write_reminder_entry(deps, project_id, id, Ok(&record)).await;
    }
    if is_over {
        reminder.finish(pool).await.map_err(failed)?;
    }
    Ok(is_over)
}
