//! The unresolved reminders: Node's `IncidentOwner:`, `AlertOwner:` and
//! `ScheduledMaintenanceOwner:SendUnresolvedReminderNotification`, with
//! `OwnerReminderBacklog` and `OwnerNotificationDeliveries`.
//!
//! Each run first tells the owners a run that stopped part way left untold, then takes every
//! record whose reminder is due, the longest due first. For each it matches the reminder rule
//! again, stops the reminders when the record has none to follow any more, and otherwise:
//!
//! 1. writes down whom the reminder is to tell - the record's owners, or the project's when it
//!    has none - as one `OwnerNotificationDelivery` row each, numbered by the reminder;
//! 2. moves the reminder on by one compare-and-set, so of two runs at once only one tells of it;
//! 3. tells each owner once, by email, SMS, call, push and WhatsApp, and waits for none of them:
//!    as Node words it, but that the email says what ends the reminders by the rule, and that
//!    owners of a maintenance event yet to start are told when it does;
//! 4. says in the record's feed whom it reached, and whom not and why, and posts its card to the
//!    record's Slack, Microsoft Teams and Mattermost channels as a reminder
//!    (`updateKinds: [Reminders]`).
//!
//! An incident's rule picks who hears of it (`reminderTarget`): its owners and its channels,
//! the owners only, or the channels only, which get a status check-in instead and no owner is
//! told. The incident's card carries the rule's own words (`reminderMessage`), names every
//! resource the incident affects (`LinkedAffectedResources`), and has Join call, Add Note and
//! View Incident buttons under it in Slack and in Microsoft Teams.
//!
//! A reminder moved on starts the record's On Update workflows that watch its reminder columns,
//! and only those (`OwnerReminderBacklog.startWorkflowsWatching`): a workflow that escalates at
//! the third reminder.

use crate::node_dates::friendly_server_date;
use crate::rules::{
    find_matching_reminder_rule, has_maintenance_started, has_reached_reminder_stop_state,
    MatchedReminderRule, ReminderRecordKind,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::future::join_all;
use ou_db_pg::workspace_messaging::{
    WorkspaceButton, WorkspaceEventType, WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceRecord,
    WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::{make_update, OwnUpdate};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::alert_feed::ALERT_FEED;
use ou_model_hooks::feed::{
    create_feed_item, FeedItem, FeedTable, BLUE_500, SCHEDULED_MAINTENANCE_FEED,
};
use ou_model_hooks::incident_feed::INCIDENT_FEED;
use ou_model_hooks::DashboardUrl;
use ou_runtime::job_failures::one_failed;
use ou_runtime::job_places::WaitsOutside;
use ou_workers::affected_resources;
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::owner_notifications::reminders::{
    about_how_long, MaintenanceStart, OwnerReminder, RemindedUntil,
};
use ou_workers::executors::owner_notifications::whom_it_reached::{
    details, linked, not_reached, rows_of, OwnerRow,
};
use ou_workers::executors::owner_notifications::{
    build_alert_reminder_request_by_id, build_incident_reminder_request_by_id,
    build_scheduled_maintenance_reminder_request_by_id, format_open_duration,
    resolve_resource_owners, start_telling_owner, DeliveryRowParams,
};
use ou_workers::executors::support::{failed, ExecutorDeps};
use ou_workers::notices_on_their_way;
use ou_workers::owner_dispatch::{owner_delivery_left_alone_since, OwnerNotificationKind};
use ou_workers::owner_words::{feed_reminded, Reached, RecordNoun};
use ou_workers::user_notifications::{
    SendUserNotificationRequest, UserNotificationService, EVENT_ALERT_REMINDER,
    EVENT_INCIDENT_REMINDER, EVENT_SCHEDULED_MAINTENANCE_REMINDER,
};
use sqlx::{PgPool, Row};
use std::time::Duration;
use tokio::time::timeout;
use uuid::Uuid;

/// How many due records one page reads.
const PAGE_SIZE: i64 = 200;

/// How many reminders a stopped run left one run takes up, at most
/// (`OwnerNotificationDeliveries.TAKEN_UP_PER_RUN_AT_MOST`).
const TAKEN_UP_PER_RUN_AT_MOST: i64 = 100;

/// How long a reminder's card waits to hear whom the reminder reached.
const KNOWN_WITHIN: Duration = Duration::from_secs(30);

/// `IncidentReminderMessage`'s limits.
const MAX_RESOURCES_LENGTH: usize = 300;
const MAX_NOTE_SNIPPET_LENGTH: usize = 500;
const MAX_CUSTOM_MESSAGE_LENGTH: usize = 1000;

/// The most video calls of an incident read (`LIMIT_PER_PROJECT`).
const VIDEO_CALLS_READ_AT_MOST: i64 = 10_000;

/// The most Join call buttons under an incident's card (`MAX_JOIN_BUTTONS`).
const MAX_JOIN_BUTTONS: usize = 3;
/// `ADD_NOTE_BUTTON_TITLE`.
const ADD_NOTE_BUTTON_TITLE: &str = "📄 Add Note";
/// `VIEW_INCIDENT_BUTTON_TITLE`.
const VIEW_INCIDENT_BUTTON_TITLE: &str = "🔗 View Incident";
/// What a press of Add Note asks of OneUptime: the note dialog in Slack, the note card in
/// Microsoft Teams (Node's `ViewAddIncidentNote`).
const ADD_INCIDENT_NOTE_ACTION: &str = "AddIncidentNote";

/// The reminder columns a move writes, which the workflows watching a record's reminders are
/// started for.
const NEXT_REMINDER_COLUMN: &str = "nextReminderNotificationAt";
const SENT_COUNT_COLUMN: &str = "reminderNotificationSentCount";

/// `ReminderTarget.WorkspaceChannelsOnly`.
const WORKSPACE_CHANNELS_ONLY: &str = "WorkspaceChannelsOnly";
/// `ReminderTarget.OwnersOnly`.
const OWNERS_ONLY: &str = "OwnersOnly";

/// What a kind of record's reminders are kept in and told through.
#[derive(Debug, Clone, Copy)]
struct Reminded {
    kind: ReminderRecordKind,
    table: &'static str,
    state_column: &'static str,
    owner_users: &'static str,
    owner_teams: &'static str,
    owner_column: &'static str,
    delivery: OwnerNotificationKind,
    /// The notification setting its owners are reminded by.
    setting: &'static str,
    noun: RecordNoun,
    feed: FeedTable,
    workspace: WorkspaceEventType,
    route: &'static str,
}

impl Reminded {
    fn of(kind: ReminderRecordKind) -> Self {
        match kind {
            ReminderRecordKind::Incident => Self {
                kind,
                table: "Incident",
                state_column: "currentIncidentStateId",
                owner_users: "IncidentOwnerUser",
                owner_teams: "IncidentOwnerTeam",
                owner_column: "incidentId",
                delivery: OwnerNotificationKind::IncidentReminder,
                setting: EVENT_INCIDENT_REMINDER,
                noun: RecordNoun::Incident,
                feed: INCIDENT_FEED,
                workspace: WorkspaceEventType::Incident,
                route: "incidents",
            },
            ReminderRecordKind::Alert => Self {
                kind,
                table: "Alert",
                state_column: "currentAlertStateId",
                owner_users: "AlertOwnerUser",
                owner_teams: "AlertOwnerTeam",
                owner_column: "alertId",
                delivery: OwnerNotificationKind::AlertReminder,
                setting: EVENT_ALERT_REMINDER,
                noun: RecordNoun::Alert,
                feed: ALERT_FEED,
                workspace: WorkspaceEventType::Alert,
                route: "alerts",
            },
            ReminderRecordKind::ScheduledMaintenance => Self {
                kind,
                table: "ScheduledMaintenance",
                state_column: "currentScheduledMaintenanceStateId",
                owner_users: "ScheduledMaintenanceOwnerUser",
                owner_teams: "ScheduledMaintenanceOwnerTeam",
                owner_column: "scheduledMaintenanceId",
                delivery: OwnerNotificationKind::ScheduledMaintenanceReminder,
                setting: EVENT_SCHEDULED_MAINTENANCE_REMINDER,
                noun: RecordNoun::MaintenanceEvent,
                feed: SCHEDULED_MAINTENANCE_FEED,
                workspace: WorkspaceEventType::ScheduledMaintenance,
                route: "scheduled-maintenance-events",
            },
        }
    }
}

/// A record's reminder columns as a run read them, which a move compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReminderColumns {
    next_at: Option<DateTime<Utc>>,
    sent_count: Option<i32>,
}

impl ReminderColumns {
    /// The number of the reminder due now (`DueReminder.number`).
    fn number(self) -> i32 {
        self.sent_count.unwrap_or(0).saturating_add(1)
    }
}

/// One reminder of one record: whom it tells, and where its card goes.
#[derive(Debug, Clone)]
struct Reminder {
    of: Reminded,
    project_id: Uuid,
    record_id: Uuid,
    /// Which reminder of the record it is: one is told apart from the next by it.
    number: i32,
    /// What ends the reminders, which the email says.
    until: RemindedUntil,
    /// Whether its card is posted to the record's channels (not `OwnersOnly`).
    posts_to_channels: bool,
    /// The rule's own words, which an incident's card ends with.
    message: Option<String>,
}

/// How the record's owners are reached by a reminder rule's target (`reminderNotifiesOwners`,
/// `reminderNotifiesWorkspaceChannels`): any other value is `OwnersAndWorkspaceChannels`.
fn targets(rule: Option<&MatchedReminderRule>) -> (bool, bool) {
    let target = rule.map(|rule| rule.reminder_target.as_str());
    (
        target != Some(WORKSPACE_CHANNELS_ONLY),
        target != Some(OWNERS_ONLY),
    )
}

/// Sends the reminders of `kind` that are due, and those a stopped run left: how many records
/// were reminded of.
pub async fn send_unresolved_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    kind: ReminderRecordKind,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let of = Reminded::of(kind);
    let now = Utc::now();
    let mut reminded = take_up_left_reminders(deps, of, deadline, now).await?;

    // Due as of the run's start: a reminder this run moves on never is again.
    let mut after: Option<(DateTime<Utc>, Uuid)> = None;
    loop {
        if deadline.has_passed() {
            break;
        }
        let starts_at = if matches!(kind, ReminderRecordKind::ScheduledMaintenance) {
            r#""startsAt""#
        } else {
            "NULL::timestamptz"
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "projectId", "nextReminderNotificationAt", "reminderNotificationSentCount",
                      COALESCE("enableReminders", TRUE) AS "enableReminders",
                      "{state}" AS "stateId", {starts_at} AS "startsAt"
               FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND "nextReminderNotificationAt" < $1
                 AND ($2::timestamptz IS NULL OR ("nextReminderNotificationAt", "_id") > ($2, $3::uuid))
               ORDER BY "nextReminderNotificationAt" ASC, "_id" ASC
               LIMIT $4"#,
            state = of.state_column,
            table = of.table,
        )))
        .bind(now)
        .bind(after.map(|(at, _)| at))
        .bind(after.map(|(_, id)| id))
        .bind(PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        let Some(last) = rows.last() else {
            break;
        };
        let last_at: Option<DateTime<Utc>> = last.try_get("nextReminderNotificationAt").ok();
        let last_id: Option<Uuid> = last.try_get("_id").ok();
        after = last_at.zip(last_id);

        for row in &rows {
            if deadline.has_passed() {
                break;
            }
            let record_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let due = DueRecord {
                project_id,
                record_id,
                read: ReminderColumns {
                    next_at: row.try_get("nextReminderNotificationAt").ok().flatten(),
                    sent_count: row.try_get("reminderNotificationSentCount").ok().flatten(),
                },
                enable_reminders: row.try_get("enableReminders").unwrap_or(true),
                state_id: row.try_get("stateId").ok().flatten(),
                starts_at: row.try_get("startsAt").ok().flatten(),
            };
            match remind(deps, of, &due, now).await {
                Ok(true) => reminded = reminded.saturating_add(1),
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(
                        record_id = %record_id,
                        project_id = %project_id,
                        table = of.table,
                        error = %error,
                        "a due reminder was not sent; the next run tries again"
                    );
                    one_failed("reminders", &error);
                }
            }
        }
        if i64::try_from(rows.len()).unwrap_or(i64::MAX) < PAGE_SIZE || after.is_none() {
            break;
        }
    }
    Ok(reminded)
}

/// A record whose reminder is due, as a page read it.
#[derive(Debug, Clone, Copy)]
struct DueRecord {
    project_id: Uuid,
    record_id: Uuid,
    read: ReminderColumns,
    enable_reminders: bool,
    state_id: Option<Uuid>,
    starts_at: Option<DateTime<Utc>>,
}

/// The rule the record is reminded by now, or none when it is not to be reminded of at all: no
/// rule matches it, it has reminders turned off, or it reached the rule's stop state.
async fn rule_reminding_of(
    pool: &PgPool,
    of: Reminded,
    project_id: Uuid,
    record_id: Uuid,
    enable_reminders: bool,
    state_id: Option<Uuid>,
) -> Result<Option<MatchedReminderRule>, String> {
    if !enable_reminders {
        return Ok(None);
    }
    let Some(rule) = find_matching_reminder_rule(pool, of.kind, project_id, record_id)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    if let Some(state_id) = state_id {
        if has_reached_reminder_stop_state(pool, of.kind, project_id, state_id, rule.until)
            .await
            .map_err(|error| error.to_string())?
        {
            return Ok(None);
        }
    }
    Ok(Some(rule))
}

/// Sends one due reminder, or stops or puts off the record's reminders: whether it went out.
async fn remind(
    deps: &ExecutorDeps,
    of: Reminded,
    due: &DueRecord,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let pool = &deps.pool;
    let Some(rule) = rule_reminding_of(
        pool,
        of,
        due.project_id,
        due.record_id,
        due.enable_reminders,
        None,
    )
    .await?
    else {
        move_from(deps, of, due, due.read, None, None, now).await?;
        return Ok(false);
    };
    let interval = ChronoDuration::minutes(rule.interval_minutes.max(1));

    // A rule that does not remind while the event is still scheduled waits for the event to move
    // into a started state rather than waiting on its planned `startsAt` clock (#21655).
    if matches!(of.kind, ReminderRecordKind::ScheduledMaintenance) && !rule.remind_while_scheduled {
        let has_started = match due.state_id {
            Some(state_id) => has_maintenance_started(pool, due.project_id, state_id)
                .await
                .map_err(|error| error.to_string())?,
            None => false,
        };
        if !has_started {
            let reference = due
                .starts_at
                .filter(|starts_at| *starts_at > now)
                .unwrap_or(now);
            move_from(
                deps,
                of,
                due,
                due.read,
                Some(reference + interval),
                None,
                now,
            )
            .await?;
            return Ok(false);
        }
    }
    if let Some(state_id) = due.state_id {
        if has_reached_reminder_stop_state(pool, of.kind, due.project_id, state_id, rule.until)
            .await
            .map_err(|error| error.to_string())?
        {
            move_from(deps, of, due, due.read, None, None, now).await?;
            return Ok(false);
        }
    }

    let (tells_owners, posts_to_channels) = targets(Some(&rule));
    let reminder = Reminder {
        of,
        project_id: due.project_id,
        record_id: due.record_id,
        number: due.read.number(),
        until: rule.until,
        posts_to_channels,
        message: rule.reminder_message.clone(),
    };

    if !tells_owners {
        // Channels only: moved on first, so of two runs at once one posts, then the status
        // check-in is posted and no owner is told.
        if !send(deps, of, due, interval, now).await? {
            return Ok(false);
        }
        let deps = deps.clone();
        notices_on_their_way::start(async move {
            write_card(&deps, &reminder, &Owners::default(), now).await;
        });
        return Ok(true);
    }

    // Whom it tells, written before it is moved on: a run stopped from here on leaves them to
    // a later run, and one stopped before the move leaves the reminder due.
    plan(deps, &reminder, now).await?;
    if !send(deps, of, due, interval, now).await? {
        return Ok(false);
    }
    tell(deps, &reminder, now).await?;
    Ok(true)
}

/// Moves the reminder on to `now + interval`, numbering it sent (`DueReminder.send`): by one
/// compare-and-set, tried again once from the columns as they are now when only the time of
/// the next one changed since they were read. Whether this run moved it.
async fn send(
    deps: &ExecutorDeps,
    of: Reminded,
    due: &DueRecord,
    interval: ChronoDuration,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let (record_id, read) = (due.record_id, due.read);
    let next_at = Some(now + interval);
    let number = Some(read.number());
    if move_from(deps, of, due, read, next_at, number, now).await? {
        return Ok(true);
    }
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "nextReminderNotificationAt", "reminderNotificationSentCount"
           FROM "{table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        table = of.table,
    )))
    .bind(record_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(row) = row else {
        return Ok(false);
    };
    let as_now = ReminderColumns {
        next_at: row.try_get("nextReminderNotificationAt").ok().flatten(),
        sent_count: row.try_get("reminderNotificationSentCount").ok().flatten(),
    };
    // Sent by another run, or the reminders stopped since.
    if as_now.sent_count != read.sent_count || as_now.next_at.is_none() {
        return Ok(false);
    }
    move_from(deps, of, due, as_now, next_at, number, now).await
}

/// Sets the record's next reminder to `next_at` (none: its reminders stop) and, when given, its
/// sent count, where its reminder columns are still `expected`: whether they were. A move
/// starts the record's On Update workflows that watch the columns it wrote, and only those
/// (`OwnerReminderBacklog.startWorkflowsWatching`).
async fn move_from(
    deps: &ExecutorDeps,
    of: Reminded,
    due: &DueRecord,
    expected: ReminderColumns,
    next_at: Option<DateTime<Utc>>,
    sent_count: Option<i32>,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let record_id = due.record_id;
    let columns: &[&str] = if sent_count.is_some() {
        &[NEXT_REMINDER_COLUMN, SENT_COUNT_COLUMN]
    } else {
        &[NEXT_REMINDER_COLUMN]
    };
    let update = OwnUpdate {
        table_name: of.table,
        id: record_id,
        project_id: Some(due.project_id),
        columns,
        is_bookkeeping: true,
    };
    let sql = format!(
        r#"UPDATE "{table}"
           SET "nextReminderNotificationAt" = $2,
               "reminderNotificationSentCount" = COALESCE($3, "reminderNotificationSentCount"),
               "updatedAt" = $6,
               "version" = "version" + 1
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "nextReminderNotificationAt" IS NOT DISTINCT FROM $4
             AND "reminderNotificationSentCount" IS NOT DISTINCT FROM $5"#,
        table = of.table,
    );
    let moved = make_update(Some(&deps.service), &deps.pool, update, move |conn| {
        Box::pin(async move {
            let moved = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(record_id)
                .bind(next_at)
                .bind(sent_count)
                .bind(expected.next_at)
                .bind(expected.sent_count)
                .bind(now)
                .execute(conn)
                .await?;
            Ok(moved.rows_affected() > 0)
        })
    });
    moved.await.map_err(|error| error.to_string())
}

/// Writes down whom `reminder` tells (`OwnerNotificationDeliveries.plan`): the record's owners,
/// or the project's when it has none, each once. While they can be neither read nor written, the
/// reminder stays due.
async fn plan(deps: &ExecutorDeps, reminder: &Reminder, now: DateTime<Utc>) -> Result<(), String> {
    let of = reminder.of;
    let owners = resolve_resource_owners(
        &deps.pool,
        reminder.project_id,
        of.owner_users,
        of.owner_teams,
        of.owner_column,
        reminder.record_id,
        true,
    );
    let (owners, is_project_owners) = owners
        .await
        .map_err(|error| format!("whom the reminder tells could not be read: {error}"))?;
    for user_id in owners {
        sqlx::query(
            r#"INSERT INTO "OwnerNotificationDelivery"
               ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence",
                "userId", "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus",
                "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $4, $5, $6, $7, 'Pending', 0, $8, 'Pending',
                       'System', $8, $8)
               ON CONFLICT DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(reminder.project_id)
        .bind(of.delivery.as_str())
        .bind(reminder.record_id)
        .bind(reminder.number)
        .bind(user_id)
        .bind(is_project_owners)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(|error| format!("whom the reminder tells could not be written: {error}"))?;
    }
    Ok(())
}

/// The owners of the reminder numbered `number`, as their rows say.
async fn owners_of(
    pool: &PgPool,
    reminder: &Reminder,
    number: i32,
) -> Result<Vec<OwnerRow>, String> {
    let (kind, record_id) = (reminder.of.delivery, reminder.record_id);
    let rows = rows_of(pool, kind, reminder.project_id, record_id, number).await;
    rows.map_err(|error| error.to_string())
}

/// Tells each owner `reminder` is still to tell, once: it is handed to all their methods, and the
/// run goes on. Behind it the reminder's card says in the record's feed whom it reached - those a
/// stopped run told among them - and is posted to the record's channels as the rule asks
/// (`notifyOwnersOfReminder`). An owner told again later is told alone, without another card.
async fn tell(deps: &ExecutorDeps, reminder: &Reminder, now: DateTime<Utc>) -> Result<(), String> {
    let pool = &deps.pool;
    let owners = owners_of(pool, reminder, reminder.number).await?;
    let is_project_owner = owners.iter().any(|owner| owner.is_project_owner);
    let notifications = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let (mut being_told, mut settled) = (Vec::new(), Vec::new());
    for user_id in owners
        .iter()
        .filter(|owner| owner.is_to_tell())
        .map(|owner| owner.user_id)
    {
        let to_owner = OwnerReminder {
            base_url: &base_url,
            project_id: reminder.project_id,
            record_id: reminder.record_id,
            user_id,
            is_project_owner,
            until: reminder.until,
            now,
        };
        let Some(request) = reminder_request(pool, reminder.of, &to_owner).await else {
            continue;
        };
        let params = DeliveryRowParams {
            project_id: reminder.project_id,
            kind: reminder.of.delivery.as_str(),
            resource_id: reminder.record_id,
            event_id: reminder.record_id,
            occurrence: reminder.number,
            user_id,
            is_project_owner,
            writes_feed: true,
            now,
        };
        if let Ok(told) = start_telling_owner(pool, &notifications, &params, &request).await {
            being_told.push(user_id);
            settled.push(told);
        }
    }
    if !owners.iter().any(OwnerRow::is_feed_pending) {
        return Ok(());
    }
    let (deps, reminder) = (deps.clone(), reminder.clone());
    notices_on_their_way::start(async move {
        // Of whoever has not heard by then, the card says that it is not known.
        let _ = timeout(KNOWN_WITHIN, join_all(settled)).outside().await;
        let owners = match owners_of(&deps.pool, &reminder, reminder.number).await {
            Ok(rows) => Owners { rows, being_told },
            Err(error) => {
                tracing::error!(
                    record_id = %reminder.record_id,
                    error = %error,
                    "whom a reminder reached could not be read; a later run writes its card"
                );
                return;
            }
        };
        let written = write_card(&deps, &reminder, &owners, now).await;
        settle_feed(&deps.pool, &reminder, written, now).await;
    });
    Ok(())
}

/// What `reminder` sends one of its owners.
async fn reminder_request(
    pool: &PgPool,
    of: Reminded,
    reminder: &OwnerReminder<'_>,
) -> Option<SendUserNotificationRequest> {
    match of.kind {
        ReminderRecordKind::Incident => build_incident_reminder_request_by_id(pool, reminder).await,
        ReminderRecordKind::Alert => build_alert_reminder_request_by_id(pool, reminder).await,
        ReminderRecordKind::ScheduledMaintenance => {
            build_scheduled_maintenance_reminder_request_by_id(pool, reminder).await
        }
    }
}

/// Says whether the reminder's feed item was written, on each of its rows still waiting for
/// it (`settleFeedItem`). While none was, those a later run is to tell go on waiting: once one of
/// them is told, that run writes it.
async fn settle_feed(pool: &PgPool, reminder: &Reminder, written: bool, now: DateTime<Utc>) {
    if let Err(error) = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "feedStatus" = CASE WHEN $5 THEN 'Written' ELSE 'NotWritten' END,
               "updatedAt" = $6, "version" = "version" + 1
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "projectId" = $4
             AND "feedStatus" = 'Pending' AND ($5 OR "status" <> 'Pending')
             AND "deletedAt" IS NULL"#,
    )
    .bind(reminder.of.delivery.as_str())
    .bind(reminder.record_id)
    .bind(reminder.number)
    .bind(reminder.project_id)
    .bind(written)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            record_id = %reminder.record_id,
            error = %error,
            "whether a reminder's feed item was written could not be recorded"
        );
    }
}

/// Tells the owners a run that stopped part way left untold, and writes the feed items it left
/// unwritten, while the record is still to be reminded of (`OwnerNotificationDeliveries.resume`):
/// how many reminders it took up. One it gives up is not counted.
async fn take_up_left_reminders(
    deps: &ExecutorDeps,
    of: Reminded,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let left = sqlx::query(
        r#"SELECT "projectId", "resourceId", "occurrence",
                  BOOL_OR("status" = 'Pending') AS "ownersLeft"
           FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "deletedAt" IS NULL
             AND ("status" = 'Pending' OR "feedStatus" = 'Pending')
             AND "attemptedAt" <= $2
           GROUP BY "projectId", "resourceId", "occurrence"
           ORDER BY MIN("attemptedAt") ASC
           LIMIT $3"#,
    )
    .bind(of.delivery.as_str())
    .bind(owner_delivery_left_alone_since(now))
    .bind(TAKEN_UP_PER_RUN_AT_MOST)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut taken_up = 0u64;
    for row in left {
        if deadline.has_passed() {
            break;
        }
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let record_id: Uuid = row.try_get("resourceId").map_err(failed)?;
        let number: i32 = row.try_get("occurrence").map_err(failed)?;
        let owners_left: bool = row.try_get("ownersLeft").unwrap_or(false);
        let result = take_up(deps, of, project_id, record_id, number, owners_left, now).await;
        match result {
            Ok(true) => taken_up = taken_up.saturating_add(1),
            Ok(false) => {}
            Err(error) => {
                tracing::error!(
                    record_id = %record_id,
                    project_id = %project_id,
                    table = of.table,
                    error = %error,
                    "a reminder a stopped run left was not taken up; the next run tries again"
                );
                one_failed("reminders", &error);
            }
        }
    }
    Ok(taken_up)
}

/// Takes up one reminder a stopped run left: whether it did, or gave it up.
async fn take_up(
    deps: &ExecutorDeps,
    of: Reminded,
    project_id: Uuid,
    record_id: Uuid,
    number: i32,
    owners_left: bool,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let record = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT COALESCE("enableReminders", TRUE) AS "enableReminders", "{state}" AS "stateId"
           FROM "{table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        state = of.state_column,
        table = of.table,
    )))
    .bind(record_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(record) = record else {
        give_up(&deps.pool, of, project_id, record_id, number, now).await;
        return Ok(false);
    };
    // Late, so asked again: a reminder that a record finished since is still open would be
    // wrong. Not of a reminder that went out, whose feed item alone is left to write.
    let rule = rule_reminding_of(
        &deps.pool,
        of,
        project_id,
        record_id,
        record.try_get("enableReminders").unwrap_or(true),
        record.try_get("stateId").ok().flatten(),
    )
    .await?;
    if owners_left && rule.is_none() {
        give_up(&deps.pool, of, project_id, record_id, number, now).await;
        return Ok(false);
    }
    let (_, posts_to_channels) = targets(rule.as_ref());
    let reminder = Reminder {
        of,
        project_id,
        record_id,
        number,
        until: rule.as_ref().map_or(RemindedUntil::Over, |rule| rule.until),
        posts_to_channels,
        message: rule.and_then(|rule| rule.reminder_message),
    };
    tell(deps, &reminder, now).await.map(|()| true)
}

/// Tells none of the owners still to tell of a reminder, and writes no feed item for it
/// (`OwnerNotificationDelivery.giveUp`).
async fn give_up(
    pool: &PgPool,
    of: Reminded,
    project_id: Uuid,
    record_id: Uuid,
    number: i32,
    now: DateTime<Utc>,
) {
    if let Err(error) = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = CASE WHEN "status" = 'Pending' THEN 'Failed' ELSE "status" END,
               "feedStatus" = CASE WHEN "feedStatus" = 'Pending' THEN 'NotWritten' ELSE "feedStatus" END,
               "updatedAt" = $5,
               "version" = "version" + 1
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "projectId" = $4
             AND ("status" = 'Pending' OR "feedStatus" = 'Pending') AND "deletedAt" IS NULL"#,
    )
    .bind(of.delivery.as_str())
    .bind(record_id)
    .bind(number)
    .bind(project_id)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            record_id = %record_id,
            error = %error,
            "that a reminder's owners are not told could not be recorded"
        );
    }
}

// ============================================================================
// The card: the feed item, posted to the record's channels
// ============================================================================

/// What a reminder's card says of its record.
#[derive(Debug, Default)]
struct RecordFacts {
    number: String,
    title: String,
    state: String,
    severity: String,
    /// Since when it is open: not of a maintenance event that is yet to start.
    opened_at: Option<DateTime<Utc>>,
    /// When a maintenance event starts that is yet to.
    starts_at: Option<DateTime<Utc>>,
}

/// The owners a reminder is to tell: none when it goes to the record's channels only.
#[derive(Debug, Default)]
struct Owners {
    /// What their rows say once they were told, or [`KNOWN_WITHIN`] has passed.
    rows: Vec<OwnerRow>,
    /// Those of them this run set out to tell.
    being_told: Vec<Uuid>,
}

impl Owners {
    /// Those a message of the reminder went to, whom no card names yet.
    fn told(&self) -> Vec<Uuid> {
        let told = self.rows.iter().filter(|owner| owner.is_told_unsaid());
        told.map(|owner| owner.user_id).collect()
    }

    /// Whether a message of the reminder went to any of them, or is on its way.
    fn are_reminded(&self) -> bool {
        self.rows.iter().any(|owner| {
            owner.is_told_unsaid()
                || owner.is_unanswered() && self.being_told.contains(&owner.user_id)
        })
    }
}

/// Whether a reminder of `owners` reached none of them, for good.
fn reached_nobody(owners: &[OwnerRow]) -> bool {
    !owners.is_empty() && owners.iter().all(OwnerRow::was_sent_nothing)
}

/// Whether the reminder before this one reached nobody either, which the feed says already.
async fn reached_nobody_before(pool: &PgPool, reminder: &Reminder) -> bool {
    let before = owners_of(pool, reminder, reminder.number.saturating_sub(1)).await;
    before.is_ok_and(|owners| reached_nobody(&owners))
}

/// Writes the reminder's card in the record's feed - that the owners were told, or a status
/// check-in when nobody was - with whom it reached named beside it, and posts it to the record's
/// channels as a reminder when the rule asks. A reminder that reached none of the owners it was
/// to tell says so in the feed, and in no channel; where the rule asks for no channel either, it
/// says that alone, and the reminders after it no more while they reach nobody. Whether it was
/// written.
async fn write_card(
    deps: &ExecutorDeps,
    reminder: &Reminder,
    owners: &Owners,
    now: DateTime<Utc>,
) -> bool {
    let of = reminder.of;
    let pool = &deps.pool;
    let has_told_owners = owners.are_reminded();
    let has_told_nobody = reached_nobody(&owners.rows);
    let card = if has_told_owners || reminder.posts_to_channels {
        Some(card(deps, reminder, has_told_owners, now).await)
    } else if has_told_nobody && !reached_nobody_before(pool, reminder).await {
        None
    } else {
        return false;
    };
    let not_told = not_reached(pool, reminder.project_id, of.setting, &owners.rows).await;
    let mut says: Vec<String> = Vec::new();
    says.extend(card.iter().map(|(card, _)| card.as_str().to_string()));
    if has_told_nobody {
        says.push(feed_reminded(
            of.noun,
            owners.rows.iter().all(|owner| owner.is_project_owner),
            Reached::nobody(not_told.iter().map(|(_, why)| *why)),
        ));
    }
    let told = linked(deps, reminder.project_id, &owners.told()).await;
    let item = FeedItem {
        record_id: reminder.record_id.to_string(),
        project_id: reminder.project_id.to_string(),
        event_type: "OwnerNotificationSent".to_string(),
        feed_info_in_markdown: says.join("\n\n"),
        more_information_in_markdown: details(pool, &told, &[], &not_told).await,
        display_color: Some(BLUE_500.to_string()),
        ..FeedItem::default()
    };
    if create_feed_item(&deps.service, of.feed, item)
        .await
        .is_none()
    {
        return false;
    }
    if let Some((card, buttons)) = card.filter(|_| reminder.posts_to_channels) {
        let mut message = WorkspaceMessage::new(
            WorkspaceRecord::new(
                reminder.project_id.to_string(),
                of.workspace,
                reminder.record_id.to_string(),
            ),
            card.into_string(),
        );
        message.update_kinds = Some(vec![WorkspaceUpdateKind::Reminders]);
        if !buttons.is_empty() {
            message
                .blocks
                .push(WorkspaceMessageBlocks::Buttons(buttons));
        }
        deps.workspace_messaging.post_message(&message).await;
    }
    true
}

/// The reminder's card, and the buttons under it in the record's channels.
async fn card(
    deps: &ExecutorDeps,
    reminder: &Reminder,
    has_told_owners: bool,
    now: DateTime<Utc>,
) -> (MarkdownText, Vec<WorkspaceButton>) {
    let of = reminder.of;
    let facts = record_facts(&deps.pool, reminder, now).await;
    let link = DashboardUrl::from_env(&deps.env).add_route(&format!(
        "/{}/{}/{}",
        reminder.project_id, of.route, reminder.record_id
    ));
    let open_for = format_open_duration(
        facts
            .opened_at
            .map_or(0, |opened_at| (now - opened_at).num_seconds()),
    );
    match of.kind {
        ReminderRecordKind::Incident => {
            incident_card(
                deps,
                reminder,
                &facts,
                &link,
                &open_for,
                has_told_owners,
                now,
            )
            .await
        }
        ReminderRecordKind::Alert => (
            FeedMarkdown::template(
                &[
                    if has_told_owners {
                        "🔔 **Reminder sent to owners of [Alert "
                    } else {
                        "🔔 **Alert status check-in for [Alert "
                    },
                    "](",
                    ")**: This alert is still **",
                    "** and has been open for **",
                    "**.",
                ],
                &[
                    MarkdownArg::Text(&facts.number),
                    MarkdownArg::Text(&link),
                    MarkdownArg::Text(&facts.state),
                    MarkdownArg::Text(&open_for),
                ],
            ),
            Vec::new(),
        ),
        ReminderRecordKind::ScheduledMaintenance => (
            maintenance_card(&facts, &link, &open_for, has_told_owners, now),
            Vec::new(),
        ),
    }
}

async fn record_facts(pool: &PgPool, reminder: &Reminder, now: DateTime<Utc>) -> RecordFacts {
    let sql = match reminder.of.kind {
        ReminderRecordKind::Incident => {
            r#"SELECT r."title",
                      COALESCE(NULLIF(r."incidentNumberWithPrefix", ''), '#' || r."incidentNumber"::text) AS "number",
                      st."name" AS "state", sev."name" AS "severity",
                      COALESCE(r."declaredAt", r."createdAt") AS "openedAt"
               FROM "Incident" r
               LEFT JOIN "IncidentState" st ON st."_id" = r."currentIncidentStateId"
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = r."incidentSeverityId"
               WHERE r."_id" = $1"#
        }
        ReminderRecordKind::Alert => {
            r#"SELECT r."title",
                      COALESCE(NULLIF(r."alertNumberWithPrefix", ''), '#' || r."alertNumber"::text) AS "number",
                      st."name" AS "state", NULL::text AS "severity", r."createdAt" AS "openedAt"
               FROM "Alert" r
               LEFT JOIN "AlertState" st ON st."_id" = r."currentAlertStateId"
               WHERE r."_id" = $1"#
        }
        ReminderRecordKind::ScheduledMaintenance => {
            r#"SELECT r."title",
                      COALESCE(NULLIF(r."scheduledMaintenanceNumberWithPrefix", ''),
                               '#' || r."scheduledMaintenanceNumber"::text) AS "number",
                      st."name" AS "state", NULL::text AS "severity"
               FROM "ScheduledMaintenance" r
               LEFT JOIN "ScheduledMaintenanceState" st
                 ON st."_id" = r."currentScheduledMaintenanceStateId"
               WHERE r."_id" = $1"#
        }
    };
    let query = sqlx::query(sql).bind(reminder.record_id);
    let row = query.fetch_optional(pool).await.ok().flatten();
    let text = |name: &str| -> String {
        row.as_ref()
            .and_then(|row| row.try_get::<Option<String>, _>(name).ok().flatten())
            .unwrap_or_default()
    };
    let state = Some(text("state"))
        .filter(|state| !state.is_empty())
        .unwrap_or_else(|| {
            match reminder.of.kind {
                ReminderRecordKind::ScheduledMaintenance => "Scheduled",
                _ => "Open",
            }
            .to_string()
        });
    let (opened_at, starts_at) = match reminder.of.kind {
        ReminderRecordKind::ScheduledMaintenance => {
            match MaintenanceStart::of(pool, reminder.record_id, now).await {
                Some(MaintenanceStart::Ahead(at)) => (None, Some(at)),
                Some(MaintenanceStart::Since(at)) => (Some(at), None),
                None => (None, None),
            }
        }
        _ => {
            let opened_at = row.as_ref().and_then(|row| row.try_get("openedAt").ok());
            (opened_at, None)
        }
    };
    RecordFacts {
        number: text("number"),
        title: text("title"),
        state,
        severity: text("severity"),
        opened_at,
        starts_at,
    }
}

/// A maintenance event's reminder card: when it starts, and once it has, how long it has been open.
fn maintenance_card(
    facts: &RecordFacts,
    link: &str,
    open_for: &str,
    has_told_owners: bool,
    now: DateTime<Utc>,
) -> MarkdownText {
    let opening = if has_told_owners {
        "🔔 **Reminder sent to owners of [Scheduled Maintenance "
    } else {
        "🔔 **Maintenance status check-in for [Scheduled Maintenance "
    };
    let is_still = ")**: This scheduled maintenance is still **";
    let [number, link, state] =
        [facts.number.as_str(), link, facts.state.as_str()].map(MarkdownArg::Text);
    match facts.starts_at {
        Some(starts_at) => FeedMarkdown::template(
            &[
                opening,
                "](",
                is_still,
                "** and starts in **",
                "**, on **",
                "**.",
            ],
            &[
                number,
                link,
                state,
                MarkdownArg::Text(&about_how_long(starts_at - now)),
                MarkdownArg::Text(&friendly_server_date(starts_at, "en")),
            ],
        ),
        None => FeedMarkdown::template(
            &[
                opening,
                "](",
                is_still,
                "** and has been open for **",
                "**.",
            ],
            &[number, link, state, MarkdownArg::Text(open_for)],
        ),
    }
}

/// `text` trimmed, and cut to `max` characters with an ellipsis when longer
/// (`truncateWithEllipsis`).
fn truncate_with_ellipsis(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let kept: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

/// How long ago a note was posted (`formatNoteAge`).
fn note_age(posted_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = (now - posted_at).num_seconds().max(0);
    if seconds < 60 {
        return "just now".to_string();
    }
    let minutes = seconds / 60;
    if minutes == 1 {
        return "1 minute ago".to_string();
    }
    if minutes < 60 {
        return format!("{minutes} minutes ago");
    }
    let hours = minutes / 60;
    let remaining = minutes % 60;
    if hours < 24 {
        let hour_word = if hours == 1 { "hour" } else { "hours" };
        if remaining == 0 {
            return format!("{hours} {hour_word} ago");
        }
        let minute_word = if remaining == 1 { "minute" } else { "minutes" };
        return format!("{hours} {hour_word} {remaining} {minute_word} ago");
    }
    let days = hours / 24;
    let day_word = if days == 1 { "day" } else { "days" };
    format!("{days} {day_word} ago")
}

/// What a call of `provider` is called (`getVideoCallNoun`).
fn video_call_noun(provider: &str) -> &'static str {
    match provider {
        "Zoom" => "Zoom meeting",
        "GoogleMeet" => "Google Meet call",
        "MicrosoftTeams" => "Microsoft Teams meeting",
        "SlackHuddle" => "Slack huddle",
        _ => "video call",
    }
}

/// An incident's reminder card (`IncidentReminderMessage.build`): what it is, how long it has
/// been open, what it affects, its latest note, its bridges, and the rule's own words; with the
/// buttons under it in the incident's channels.
async fn incident_card(
    deps: &ExecutorDeps,
    reminder: &Reminder,
    facts: &RecordFacts,
    link: &str,
    open_for: &str,
    has_told_owners: bool,
    now: DateTime<Utc>,
) -> (MarkdownText, Vec<WorkspaceButton>) {
    let pool = &deps.pool;
    let mut parts: Vec<MarkdownText> = Vec::new();
    let incident = FeedMarkdown::template(
        &["[Incident ", "](", ")"],
        &[MarkdownArg::Text(&facts.number), MarkdownArg::Text(link)],
    );
    let opening = if has_told_owners {
        "🔔 **Reminder sent to owners of "
    } else {
        "🔔 **Incident status check-in for "
    };
    let title = facts.title.trim();
    parts.push(if title.is_empty() {
        FeedMarkdown::template(&[opening, "**"], &[MarkdownArg::Markdown(&incident)])
    } else {
        FeedMarkdown::template(
            &[opening, "**: **", "**"],
            &[MarkdownArg::Markdown(&incident), MarkdownArg::Text(title)],
        )
    });
    let severity = facts.severity.trim();
    parts.push(if severity.is_empty() {
        FeedMarkdown::template(
            &[
                "This incident is still **",
                "** and has been open for **",
                "**.",
            ],
            &[MarkdownArg::Text(&facts.state), MarkdownArg::Text(open_for)],
        )
    } else {
        FeedMarkdown::template(
            &[
                "This incident is still **",
                "** (**",
                "**) and has been open for **",
                "**.",
            ],
            &[
                MarkdownArg::Text(&facts.state),
                MarkdownArg::Text(severity),
                MarkdownArg::Text(open_for),
            ],
        )
    });

    // Every resource the incident's Affected Resources card lists, not its monitors alone.
    let resources =
        affected_resources::text_for_incident(pool, reminder.project_id, reminder.record_id, "")
            .await;
    let resources = truncate_with_ellipsis(&resources, MAX_RESOURCES_LENGTH);
    if !resources.is_empty() {
        parts.push(FeedMarkdown::template(
            &["🌎 **Affected Resources**: ", ""],
            &[MarkdownArg::Text(&resources)],
        ));
    }

    match latest_note(pool, reminder.record_id).await {
        Some((note, posted_at, is_public)) => {
            let snippet =
                FeedMarkdown::as_markdown(&truncate_with_ellipsis(&note, MAX_NOTE_SNIPPET_LENGTH));
            let kind = if is_public {
                "Public note"
            } else {
                "Internal note"
            };
            let age = note_age(posted_at, now);
            parts.push(FeedMarkdown::template(
                &["📝 **Latest Update** (", ", ", "):\n", ""],
                &[
                    MarkdownArg::Text(kind),
                    MarkdownArg::Text(&age),
                    MarkdownArg::Markdown(&snippet),
                ],
            ));
        }
        None => parts.push(FeedMarkdown::as_markdown(
            "📝 **Latest Update**: No updates posted yet — please share the latest status.",
        )),
    }

    let calls: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "provider", "joinUrl" FROM "IncidentVideoCall"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $2"#,
    )
    .bind(reminder.record_id)
    .bind(VIDEO_CALLS_READ_AT_MOST)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    let mut bridges: Vec<(String, String)> = Vec::new();
    for (provider, join_url) in calls {
        let join_url = join_url.trim().to_string();
        if join_url.is_empty() || !seen.insert(join_url.clone()) {
            continue;
        }
        bridges.push((provider.clone(), join_url.clone()));
        let words = if provider == "SlackHuddle" {
            "Join the huddle"
        } else {
            "Join the call"
        };
        parts.push(FeedMarkdown::template(
            &["📞 **Incident Bridge** (", "): **[", "](", ")**"],
            &[
                MarkdownArg::Text(video_call_noun(&provider)),
                MarkdownArg::Text(words),
                MarkdownArg::Text(&join_url),
            ],
        ));
    }

    let message = truncate_with_ellipsis(
        reminder.message.as_deref().unwrap_or_default(),
        MAX_CUSTOM_MESSAGE_LENGTH,
    );
    if !message.is_empty() {
        parts.push(FeedMarkdown::as_markdown(&message));
    }
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    (
        FeedMarkdown::join(&parts, "\n\n"),
        incident_card_buttons(reminder.record_id, link, &bridges),
    )
}

/// The buttons under an incident's reminder card (`IncidentReminderMessage.getActionBlocks`): a
/// Join call for each of its first three bridges with a link, the first of them the card's main
/// action; Add Note, whose press opens the note dialog in Slack and the note card in Microsoft
/// Teams; and View Incident.
fn incident_card_buttons(
    incident_id: Uuid,
    link: &str,
    bridges: &[(String, String)],
) -> Vec<WorkspaceButton> {
    let both = vec![WorkspaceType::Slack, WorkspaceType::MicrosoftTeams];
    let mut buttons: Vec<WorkspaceButton> = Vec::new();
    for (provider, join_url) in bridges.iter().take(MAX_JOIN_BUTTONS) {
        if !is_link(join_url) {
            continue;
        }
        buttons.push(WorkspaceButton {
            title: join_button_title(provider).to_owned(),
            url: Some(join_url.clone()),
            action_id: "JoinVideoCall".to_owned(),
            value: String::new(),
            is_primary: buttons.is_empty(),
            workspaces: both.clone(),
        });
    }
    let incident_id = incident_id.to_string();
    buttons.push(WorkspaceButton {
        title: ADD_NOTE_BUTTON_TITLE.to_owned(),
        url: None,
        action_id: ADD_INCIDENT_NOTE_ACTION.to_owned(),
        value: incident_id.clone(),
        is_primary: false,
        workspaces: both.clone(),
    });
    if is_link(link) {
        buttons.push(WorkspaceButton {
            title: VIEW_INCIDENT_BUTTON_TITLE.to_owned(),
            url: Some(link.to_owned()),
            action_id: "ViewIncident".to_owned(),
            value: incident_id,
            is_primary: false,
            workspaces: both,
        });
    }
    buttons
}

/// What a bridge's Join button says (`VideoCallMessages.getJoinButtonTitle`).
fn join_button_title(provider: &str) -> &'static str {
    if provider == "SlackHuddle" {
        "🎧 Join huddle"
    } else {
        "📞 Join call"
    }
}

/// Whether `text` is a web address a button can open (`URL.fromString`).
fn is_link(text: &str) -> bool {
    url::Url::parse(text.trim()).is_ok_and(|link| matches!(link.scheme(), "http" | "https"))
}

/// The incident's latest public or internal note with words in it: what it says, when it was
/// posted, and whether it is public.
async fn latest_note(pool: &PgPool, incident_id: Uuid) -> Option<(String, DateTime<Utc>, bool)> {
    let mut candidates = Vec::new();
    for (table, is_public) in [
        ("IncidentPublicNote", true),
        ("IncidentInternalNote", false),
    ] {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "note", COALESCE("postedAt", "createdAt") AS "at"
               FROM "{table}"
               WHERE "incidentId" = $1 AND "deletedAt" IS NULL
               ORDER BY "postedAt" DESC, "createdAt" DESC
               LIMIT 1"#
        )))
        .bind(incident_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        let Some(row) = row else {
            continue;
        };
        let note: Option<String> = row.try_get("note").ok().flatten();
        let at: Option<DateTime<Utc>> = row.try_get("at").ok().flatten();
        if let (Some(note), Some(at)) = (note.filter(|note| !note.trim().is_empty()), at) {
            candidates.push((note, at, is_public));
        }
    }
    // The latest first; of two posted at once, the public one.
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
    candidates.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rules_target_says_who_hears_of_the_reminder() {
        assert_eq!(targets(None), (true, true));
        let mut rule = MatchedReminderRule {
            id: Uuid::nil(),
            interval_minutes: 5,
            until: RemindedUntil::Over,
            remind_while_scheduled: false,
            reminder_target: "OwnersAndWorkspaceChannels".to_string(),
            reminder_message: None,
        };
        assert_eq!(targets(Some(&rule)), (true, true));
        rule.reminder_target = "WorkspaceChannelsOnly".to_string();
        assert_eq!(targets(Some(&rule)), (false, true));
        rule.reminder_target = "OwnersOnly".to_string();
        assert_eq!(targets(Some(&rule)), (true, false));
        // A value Node does not know reaches both, as Node's `getEffectiveReminderTarget` does.
        rule.reminder_target = "WorkspaceChannels".to_string();
        assert_eq!(targets(Some(&rule)), (true, true));
    }

    #[test]
    fn a_notes_age_and_a_long_text_read_as_in_node() {
        let now = Utc::now();
        assert_eq!(note_age(now, now), "just now");
        assert_eq!(
            note_age(now - ChronoDuration::minutes(1), now),
            "1 minute ago"
        );
        assert_eq!(
            note_age(now - ChronoDuration::minutes(59), now),
            "59 minutes ago"
        );
        assert_eq!(
            note_age(now - ChronoDuration::minutes(60), now),
            "1 hour ago"
        );
        assert_eq!(
            note_age(now - ChronoDuration::minutes(121), now),
            "2 hours 1 minute ago"
        );
        assert_eq!(note_age(now - ChronoDuration::hours(49), now), "2 days ago");
        assert_eq!(truncate_with_ellipsis("  short  ", 10), "short");
        assert_eq!(truncate_with_ellipsis("abcdef ghij", 8), "abcdef…");
        assert_eq!(video_call_noun("GoogleMeet"), "Google Meet call");
        assert_eq!(video_call_noun("CustomLink"), "video call");
    }
}
