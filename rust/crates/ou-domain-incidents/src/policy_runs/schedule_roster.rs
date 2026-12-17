//! Production executors for schedule roster refresh, shift reminders, layer-change
//! announcements, notification-rule severity backfill, and weekly on-call readiness digests
//! (`#14414` Finding 7, `#14417` Finding 1, `#14397` Finding 4).

use crate::escalation::schedule_layer_inputs;
use crate::policy_runs::schedule_handoff::{
    single_attached_policy_id, tell_schedule_handoff, HandoffDeps, HandoffTurn, StoredRoster,
};
use crate::schedule_math::{
    is_turn_pausing, is_turn_resuming, roster_turn_key, ScheduleResolution, UserOverrideRecord,
};
use crate::state::DomainError;
use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::LockRequest;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Job name for refreshing on-call schedule rosters & handoffs.
pub const REFRESH_HANDOFF_TIME: &str = "OnCallDutySchedule:RefreshHandoffTime";
/// Job name for sending upcoming on-call shift reminders.
pub const SEND_SHIFT_REMINDERS: &str = "OnCallDutySchedule:SendShiftReminders";
/// Job name for notifying responders after schedule layer edits settle.
pub const TELL_LAYER_CHANGES: &str = "OnCallDutySchedule:TellLayerChanges";
/// Job name for copying responder paging ladders onto newly created severities.
pub const BACKFILL_NOTIFICATION_RULES_FOR_NEW_SEVERITIES: &str =
    "OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities";
/// Job name for sending project owners a weekly summary of unreachable responders.
pub const WEEKLY_READINESS_DIGEST: &str = "OnCallDutyPolicy:WeeklyReadinessDigest";

const SHIFT_REMINDER_BATCH_LIMIT: i64 = 200;
const STALE_REMINDER_CLAIM_MINUTES: i64 = 10;

/// What one roster refresh did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterRefresh {
    /// The schedule is gone.
    Missing,
    /// The same people, the same times, the same turn: nobody to tell, nothing written.
    Unchanged,
    /// Its people were told, and the new roster stored.
    Changed,
}

/// The roster `schedule_id` stores, or `None` when the schedule is gone.
async fn read_stored_roster(
    pool: &PgPool,
    schedule_id: Uuid,
) -> Result<Option<StoredRoster>, DomainError> {
    let row = sqlx::query(
        r#"SELECT "currentUserIdOnRoster", "rosterHandoffAt", "nextUserIdOnRoster",
                  "rosterNextHandoffAt", "rosterStartAt", "rosterNextStartAt",
                  "rosterTurnKey", "rosterOffHoursUntil"
           FROM "OnCallDutyPolicySchedule"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(StoredRoster {
        current_user_id: row.try_get("currentUserIdOnRoster").map_err(db_err)?,
        handoff_at: row.try_get("rosterHandoffAt").map_err(db_err)?,
        next_user_id: row.try_get("nextUserIdOnRoster").map_err(db_err)?,
        next_handoff_at: row.try_get("rosterNextHandoffAt").map_err(db_err)?,
        start_at: row.try_get("rosterStartAt").map_err(db_err)?,
        next_start_at: row.try_get("rosterNextStartAt").map_err(db_err)?,
        turn_key: row.try_get("rosterTurnKey").map_err(db_err)?,
        off_hours_until: row.try_get("rosterOffHoursUntil").map_err(db_err)?,
    }))
}

/// Stores `roster` on `schedule_id`, as Node's refresh writes it (without hooks). A layer
/// change waiting on `rosterRefreshDueAt` is left waiting: `TellLayerChanges` tells it.
async fn store_roster(
    pool: &PgPool,
    schedule_id: Uuid,
    roster: &StoredRoster,
) -> Result<(), DomainError> {
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "currentUserIdOnRoster" = $2,
               "rosterHandoffAt" = $3,
               "nextUserIdOnRoster" = $4,
               "rosterNextHandoffAt" = $5,
               "rosterStartAt" = $6,
               "rosterNextStartAt" = $7,
               "rosterTurnKey" = $8,
               "rosterOffHoursUntil" = $9,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_id)
    .bind(roster.current_user_id)
    .bind(roster.handoff_at)
    .bind(roster.next_user_id)
    .bind(roster.next_handoff_at)
    .bind(roster.start_at)
    .bind(roster.next_start_at)
    .bind(
        roster
            .turn_key
            .as_deref()
            .map(|key| key.chars().take(500).collect::<String>()),
    )
    .bind(roster.off_hours_until)
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Works out who is on call in `schedule_id` now and next, and when, and tells the people of
/// a change before it stores it (Node's
/// `OnCallDutyPolicyScheduleService.refreshCurrentUserIdAndHandoffTimeInSchedule`):
///
/// - a schedule attached to exactly one policy is worked out with that policy's own
///   overrides too, as its pages are;
/// - the turn of active hours the roster is in is kept between the turn's windows, so a
///   person is told once for a turn, not at each of its windows;
/// - the same roster is nobody's news, and is not written again;
/// - a changed one tells its people through their notification settings, once for each
///   policy that pages the schedule, and keeps each rule's time logs
///   ([`tell_schedule_handoff`]); only then is it stored, so a failed send is sent again
///   on the next run rather than never.
///
/// One refresh of a schedule at a time, across processes (Node's per-schedule
/// `Semaphore.lock`, on the same Valkey key): a second waits, then finds the roster stored
/// and nothing to tell, so nobody is paged twice for one change. When the lock cannot be
/// had within 15 seconds, it goes on without it, as Node does.
pub async fn refresh_one_schedule_roster(
    deps: &HandoffDeps<'_>,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<RosterRefresh, DomainError> {
    let lock = match deps
        .locks
        .lock(LockRequest {
            lock_timeout: Some(std::time::Duration::from_secs(60)),
            acquire_timeout: Some(std::time::Duration::from_secs(15)),
            retry_interval: Some(std::time::Duration::from_millis(200)),
            acquire_attempts_limit: Some(100),
            ..LockRequest::new(
                "OnCallDutyPolicyScheduleService.refreshRoster",
                schedule_id.to_string(),
            )
        })
        .await
    {
        Ok(lock) => Some(lock),
        Err(err) => {
            tracing::debug!(schedule_id = %schedule_id, error = %err, "Proceeding with roster refresh without a per-schedule lock (could not acquire)");
            None
        }
    };
    let refreshed = refresh_locked_schedule_roster(deps, schedule_id, now).await;
    if let Some(lock) = lock {
        if let Err(err) = deps.locks.release(&lock).await {
            tracing::error!(schedule_id = %schedule_id, error = %err, "Could not release a schedule's roster refresh lock");
        }
    }
    refreshed
}

async fn refresh_locked_schedule_roster(
    deps: &HandoffDeps<'_>,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<RosterRefresh, DomainError> {
    let Some(schedule) = deps
        .oncall_store
        .get_schedule(&schedule_id.to_string())
        .await?
    else {
        return Ok(RosterRefresh::Missing);
    };
    let Some(previous) = read_stored_roster(deps.pool, schedule_id).await? else {
        return Ok(RosterRefresh::Missing);
    };
    let policy_id = single_attached_policy_id(deps.pool, schedule_id)
        .await?
        .map(|id| id.to_string());
    let layers = schedule_layer_inputs(deps.oncall_store, &schedule).await?;
    let overrides: Vec<UserOverrideRecord> = deps
        .oncall_store
        .list_overrides(&schedule.project_id)
        .await?
        .into_iter()
        .map(|o| o.record)
        .collect();
    let snapshot = ScheduleResolution::roster_snapshot(
        &layers,
        &overrides,
        policy_id.as_deref(),
        schedule.covers_only_active_hours,
        now,
    );

    let previous_user = previous.current_user_id.map(|id| id.to_string());
    let current_turn = snapshot.roster_turn_key.as_deref();
    let next_turn = snapshot.next_turn_key.as_deref();
    let turn = HandoffTurn {
        is_resuming: is_turn_resuming(
            previous_user.as_deref(),
            previous.turn_key.as_deref(),
            current_turn,
        ),
        is_pausing: is_turn_pausing(
            previous_user.as_deref(),
            previous.turn_key.as_deref(),
            current_turn,
            next_turn,
        ),
        current_turn_ends_at: snapshot.current_turn_ends_at,
        next_turn_ends_at: snapshot.next_turn_ends_at,
    };
    let new = StoredRoster {
        current_user_id: snapshot
            .current_user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok()),
        handoff_at: snapshot.roster_handoff_at,
        next_user_id: snapshot
            .next_user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok()),
        next_handoff_at: snapshot.roster_next_handoff_at,
        start_at: snapshot.roster_start_at,
        next_start_at: snapshot.roster_next_start_at,
        turn_key: roster_turn_key(previous.turn_key.as_deref(), current_turn, next_turn),
        off_hours_until: snapshot.roster_off_hours_until,
    };
    if previous.is_same(&new) {
        return Ok(RosterRefresh::Unchanged);
    }
    tell_schedule_handoff(deps, schedule_id, &previous, &new, &turn, now).await?;
    store_roster(deps.pool, schedule_id, &new).await?;
    // Somebody else is on call now: the Slack user groups and Microsoft Teams
    // tags that follow this schedule take them, at the user group job's next
    // minute (Node's `requestSyncForSchedules`, once the new roster is saved).
    if previous.current_user_id != new.current_user_id {
        ou_notifications::workspace_user_groups::request_sync_for_schedules(
            deps.pool,
            &[schedule_id],
        )
        .await;
    }
    Ok(RosterRefresh::Changed)
}

/// How many schedules one read of [`run_refresh_handoff_time`] takes (Node's `BATCH_SIZE`).
const HANDOFF_BATCH_SIZE: i64 = 500;

/// Schedules whose hand-off is due (Node's first predicate).
const DUE_HANDOFF: &str = r#"SELECT "_id" FROM "OnCallDutyPolicySchedule"
   WHERE "deletedAt" IS NULL AND "rosterHandoffAt" <= $1
     AND ($2::uuid IS NULL OR "_id" > $2)
   ORDER BY "_id" ASC LIMIT $3"#;

/// Schedules with nobody on call whose next shift is due (Node's second predicate).
const DUE_NEXT_START: &str = r#"SELECT "_id" FROM "OnCallDutyPolicySchedule"
   WHERE "deletedAt" IS NULL AND "rosterNextStartAt" <= $1 AND "rosterHandoffAt" IS NULL
     AND ($2::uuid IS NULL OR "_id" > $2)
   ORDER BY "_id" ASC LIMIT $3"#;

/// Schedules with no roster at all - except one whose layer change waits on
/// `rosterRefreshDueAt`, which `TellLayerChanges` tells (Node's third predicate).
const NO_ROSTER: &str = r#"SELECT "_id" FROM "OnCallDutyPolicySchedule"
   WHERE "deletedAt" IS NULL AND "currentUserIdOnRoster" IS NULL
     AND "rosterHandoffAt" IS NULL AND "rosterNextStartAt" IS NULL
     AND "rosterRefreshDueAt" IS NULL
     AND ($1::uuid IS NULL OR "_id" > $1)
   ORDER BY "_id" ASC LIMIT $2"#;

/// Runs `OnCallDutySchedule:RefreshHandoffTime` (Node's job of that name): every schedule
/// whose hand-off is due, whose next shift is due with nobody on call, or that has no
/// roster yet, read in bounded batches by id so a large install neither reads them all at
/// once nor misses those past a limit, each refreshed once a run
/// ([`refresh_one_schedule_roster`]). Returns how many it looked at.
pub async fn run_refresh_handoff_time(
    deps: &HandoffDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut processed = 0u64;
    for predicate in [DUE_HANDOFF, DUE_NEXT_START, NO_ROSTER] {
        if has_passed() {
            break;
        }
        let mut after: Option<Uuid> = None;
        while !has_passed() {
            let batch: Vec<Uuid> = if predicate == NO_ROSTER {
                sqlx::query_scalar(predicate)
                    .bind(after)
                    .bind(HANDOFF_BATCH_SIZE)
                    .fetch_all(deps.pool)
                    .await
            } else {
                sqlx::query_scalar(predicate)
                    .bind(now)
                    .bind(after)
                    .bind(HANDOFF_BATCH_SIZE)
                    .fetch_all(deps.pool)
                    .await
            }
            .map_err(db_err)?;
            for schedule_id in &batch {
                if has_passed() {
                    break;
                }
                if !seen.insert(*schedule_id) {
                    continue;
                }
                processed = processed.saturating_add(1);
                if let Err(err) = refresh_one_schedule_roster(deps, *schedule_id, now).await {
                    tracing::error!(
                        schedule_id = %schedule_id,
                        error = %err,
                        "Error refreshing current user and handoff time for schedule"
                    );
                }
            }
            if i64::try_from(batch.len()).unwrap_or(i64::MAX) < HANDOFF_BATCH_SIZE {
                break;
            }
            after = batch.last().copied();
        }
    }
    Ok(processed)
}

/// Runs `OnCallDutySchedule:SendShiftReminders`: finds upcoming shifts matching each user's
/// `UserOnCallShiftReminder` lead time against `rosterNextStartAt` (NOT `rosterNextHandoffAt`),
/// claims the reminder log with `sentAt = NULL`, delivers the reminder email, and stamps
/// `sentAt = NOW()` ONLY after real delivery succeeds (`#14417` Finding 1).
pub async fn run_send_shift_reminders(
    pool: &PgPool,
    mail_service: Option<&Arc<MailService>>,
    public_base_url: &str,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    if has_passed() {
        return Ok(0);
    }
    let Some(mail) = mail_service else {
        // Never stamp fake sentAt rows when no delivery transport is configured.
        return Ok(0);
    };

    let rows = sqlx::query(
        r#"SELECT s."_id" AS "scheduleId",
                  s."projectId",
                  s."name" AS "scheduleName",
                  s."nextUserIdOnRoster" AS "userId",
                  COALESCE(s."rosterNextStartAt", s."rosterHandoffAt") AS "shiftStartsAt",
                  r."minutesBeforeShift"
           FROM "OnCallDutyPolicySchedule" AS s
           INNER JOIN "UserOnCallShiftReminder" AS r
             ON r."projectId" = s."projectId"
            AND r."userId" = s."nextUserIdOnRoster"
            AND r."deletedAt" IS NULL
           WHERE s."deletedAt" IS NULL
             AND s."nextUserIdOnRoster" IS NOT NULL
             AND COALESCE(s."rosterNextStartAt", s."rosterHandoffAt") IS NOT NULL
             AND COALESCE(s."rosterNextStartAt", s."rosterHandoffAt") > $1
             AND COALESCE(s."rosterNextStartAt", s."rosterHandoffAt")
                 - make_interval(mins => GREATEST(r."minutesBeforeShift", 1)::int) <= $1
           ORDER BY COALESCE(s."rosterNextStartAt", s."rosterHandoffAt") ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(SHIFT_REMINDER_BATCH_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let stale_claim_before = now - Duration::minutes(STALE_REMINDER_CLAIM_MINUTES);
    let mut sent_count = 0u64;

    for row in rows {
        if has_passed() {
            break;
        }
        let schedule_id: Uuid = row.try_get("scheduleId").map_err(db_err)?;
        let project_id: Uuid = row.try_get("projectId").map_err(db_err)?;
        let schedule_name: String = row.try_get("scheduleName").unwrap_or_default();
        let user_id: Uuid = row.try_get("userId").map_err(db_err)?;
        let shift_starts_at: DateTime<Utc> = row.try_get("shiftStartsAt").map_err(db_err)?;
        let minutes_before: i32 = row.try_get("minutesBeforeShift").map_err(db_err)?;

        // Check whether already sent or actively claimed within lease window.
        let existing: Option<(Uuid, Option<DateTime<Utc>>, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "_id", "sentAt", "claimedAt"
               FROM "UserOnCallShiftReminderLog"
               WHERE "deletedAt" IS NULL
                 AND "onCallDutyPolicyScheduleId" = $1
                 AND "userId" = $2
                 AND "shiftStartsAt" = $3
                 AND "minutesBeforeShift" = $4
               LIMIT 1"#,
        )
        .bind(schedule_id)
        .bind(user_id)
        .bind(shift_starts_at)
        .bind(minutes_before)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;

        let log_id = match existing {
            Some((_, Some(_), _)) => continue, // Already sent
            Some((_, None, claimed_at)) if claimed_at > stale_claim_before => continue, // In flight
            Some((id, None, _)) => {
                // Reclaim stale un-sent attempt.
                if let Err(err) = sqlx::query(
                    r#"UPDATE "UserOnCallShiftReminderLog"
                       SET "claimedAt" = $2, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "sentAt" IS NULL AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(now)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        reminder_log_id = %id,
                        error = %err,
                        "Failed reclaiming stale UserOnCallShiftReminderLog"
                    );
                }
                id
            }
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "UserOnCallShiftReminderLog"
                       ("_id", "version", "projectId", "userId", "onCallDutyPolicyScheduleId",
                        "shiftStartsAt", "minutesBeforeShift", "kind", "claimedAt", "sentAt",
                        "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, 'reminder', $7, NULL, 'System', $7, $7)"#,
                )
                .bind(id)
                .bind(project_id)
                .bind(user_id)
                .bind(schedule_id)
                .bind(shift_starts_at)
                .bind(minutes_before)
                .bind(now)
                .execute(pool)
                .await
                .map_err(db_err)?;
                id
            }
        };

        let Some(recipient_email) = lookup_user_notification_email(pool, project_id, user_id).await
        else {
            continue;
        };
        let schedule_url = format!(
            "{}/dashboard/{}/on-call-duty/schedules/{}",
            public_base_url.trim_end_matches('/'),
            project_id,
            schedule_id
        );
        let subject = format!(
            "Upcoming on-call shift: {} starts in {} minutes",
            schedule_name,
            minutes_before.max(1)
        );
        let body = format!(
            "<p>Your on-call shift on schedule <strong>{}</strong> begins at <strong>{}</strong>.</p><p><a href=\"{}\">View schedule</a></p>",
            escape_html(&schedule_name),
            shift_starts_at.to_rfc3339(),
            escape_html(&schedule_url),
        );
        let delivered = send_simple_email(
            mail,
            &recipient_email,
            &subject,
            &body,
            Some(&project_id.to_string()),
            Some(&user_id.to_string()),
        )
        .await;

        if delivered {
            if let Err(err) = sqlx::query(
                r#"UPDATE "UserOnCallShiftReminderLog"
                   SET "sentAt" = NOW(), "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(log_id)
            .execute(pool)
            .await
            {
                tracing::error!(
                    reminder_log_id = %log_id,
                    error = %err,
                    "Failed stamping sentAt on UserOnCallShiftReminderLog"
                );
            }
            sent_count = sent_count.saturating_add(1);
        }
    }

    Ok(sent_count)
}

/// At most how many waiting layer changes one run tells (Node's
/// `ScheduleLayerChanges.MAX_CHANGES_PER_RUN`).
const LAYER_CHANGES_PER_RUN: i64 = 100;

/// Runs `OnCallDutySchedule:TellLayerChanges` (Node's `ScheduleLayerChanges.tellDueChanges`):
/// each schedule whose layers were changed through the API and have been quiet since
/// (`rosterRefreshDueAt`) has its roster worked out once, telling the people of the change
/// as a hand-off does ([`refresh_one_schedule_roster`], best-effort), and its change is let
/// go - unless its layers were written again meanwhile, which waits for its own quiet period.
pub async fn run_tell_layer_changes(
    deps: &HandoffDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    if has_passed() {
        return Ok(0);
    }
    let due: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "_id", "rosterRefreshDueAt"
           FROM "OnCallDutyPolicySchedule"
           WHERE "deletedAt" IS NULL
             AND "rosterRefreshDueAt" <= $1
           ORDER BY "rosterRefreshDueAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(LAYER_CHANGES_PER_RUN)
    .fetch_all(deps.pool)
    .await
    .map_err(db_err)?;

    let mut told = 0u64;
    for (schedule_id, due_at) in due {
        if has_passed() {
            break;
        }
        if let Err(err) = refresh_one_schedule_roster(deps, schedule_id, now).await {
            tracing::error!(
                schedule_id = %schedule_id,
                error = %err,
                "Error refreshing the roster of an on-call schedule after a change to its layers (best-effort)"
            );
        }
        // Let go only of the change as read: a write since has moved it.
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NULL
               WHERE "_id" = $1 AND "rosterRefreshDueAt" = $2"#,
        )
        .bind(schedule_id)
        .bind(due_at)
        .execute(deps.pool)
        .await
        .map_err(db_err)?;
        told = told.saturating_add(1);
    }
    Ok(told)
}

/// Copies existing responder notification rule ladders onto any active `IncidentSeverity` or
/// `AlertSeverity` in `project_id` that a responder has no rules (and no opt-out) for
/// (`#14414` Finding 7).
pub async fn backfill_notification_rules_for_project(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<u64, DomainError> {
    let mut created = 0u64;

    // 1. Incident & Incident Episode severities
    let inc_sevs: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY "order" ASC, "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    if inc_sevs.len() >= 2 {
        for rule_type in [
            "When incident on-call policy is executed",
            "When incident episode on-call policy is executed",
        ] {
            created = created.saturating_add(
                backfill_severity_rules_for_type(pool, project_id, rule_type, true, &inc_sevs)
                    .await?,
            );
        }
    }

    // 2. Alert & Alert Episode severities
    let alert_sevs: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY "order" ASC, "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    if alert_sevs.len() >= 2 {
        for rule_type in [
            "When alert on-call policy is executed",
            "When alert episode on-call policy is executed",
        ] {
            created = created.saturating_add(
                backfill_severity_rules_for_type(pool, project_id, rule_type, false, &alert_sevs)
                    .await?,
            );
        }
    }

    Ok(created)
}

#[derive(Clone)]
struct RuleTemplateRow {
    notify_after_minutes: i32,
    repeat_every_minutes: Option<i32>,
    push_level: Option<String>,
    user_email_id: Option<Uuid>,
    user_sms_id: Option<Uuid>,
    user_call_id: Option<Uuid>,
    user_push_id: Option<Uuid>,
    user_whatsapp_id: Option<Uuid>,
    user_telegram_id: Option<Uuid>,
    user_slack_id: Option<Uuid>,
    user_teams_id: Option<Uuid>,
    user_mattermost_id: Option<Uuid>,
    user_webhook_id: Option<Uuid>,
    custom_channel_id: Option<Uuid>,
}

async fn backfill_severity_rules_for_type(
    pool: &PgPool,
    project_id: Uuid,
    rule_type: &str,
    is_incident_sev: bool,
    severities: &[Uuid],
) -> Result<u64, DomainError> {
    let sev_col = if is_incident_sev {
        "incidentSeverityId"
    } else {
        "alertSeverityId"
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "userId", "{sev_col}" AS "sevId",
                  "notifyAfterMinutes", "repeatEveryMinutes", "pushNotificationLevel",
                  COALESCE("isOptOut", FALSE) AS "isOptOut",
                  "userEmailId", "userSmsId", "userCallId", "userPushId",
                  "userWhatsAppId", "userTelegramId", "userSlackId",
                  "userMicrosoftTeamsId", "userMattermostId",
                  "userWebhookId", "customNotificationChannelId"
           FROM "UserNotificationRule"
           WHERE "projectId" = $1
             AND "ruleType" = $2
             AND "{sev_col}" IS NOT NULL
             AND "deletedAt" IS NULL
           ORDER BY "notifyAfterMinutes" ASC, "_id" ASC"#
    )))
    .bind(project_id)
    .bind(rule_type)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut per_user_by_sev: HashMap<Uuid, HashMap<Uuid, Vec<RuleTemplateRow>>> = HashMap::new();
    let mut per_user_covered_sevs: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();

    for row in rows {
        let user_id: Uuid = row.try_get("userId").map_err(db_err)?;
        let Some(sev_id) = row.try_get::<Option<Uuid>, _>("sevId").ok().flatten() else {
            continue;
        };
        per_user_covered_sevs
            .entry(user_id)
            .or_default()
            .insert(sev_id);
        let opt_out: bool = row.try_get("isOptOut").unwrap_or(false);
        if opt_out {
            continue;
        }
        let tpl = RuleTemplateRow {
            notify_after_minutes: row.try_get("notifyAfterMinutes").unwrap_or(0),
            repeat_every_minutes: row.try_get("repeatEveryMinutes").ok().flatten(),
            push_level: row.try_get("pushNotificationLevel").ok().flatten(),
            user_email_id: row.try_get("userEmailId").ok().flatten(),
            user_sms_id: row.try_get("userSmsId").ok().flatten(),
            user_call_id: row.try_get("userCallId").ok().flatten(),
            user_push_id: row.try_get("userPushId").ok().flatten(),
            user_whatsapp_id: row.try_get("userWhatsAppId").ok().flatten(),
            user_telegram_id: row.try_get("userTelegramId").ok().flatten(),
            user_slack_id: row.try_get("userSlackId").ok().flatten(),
            user_teams_id: row.try_get("userMicrosoftTeamsId").ok().flatten(),
            user_mattermost_id: row.try_get("userMattermostId").ok().flatten(),
            user_webhook_id: row.try_get("userWebhookId").ok().flatten(),
            custom_channel_id: row.try_get("customNotificationChannelId").ok().flatten(),
        };
        per_user_by_sev
            .entry(user_id)
            .or_default()
            .entry(sev_id)
            .or_default()
            .push(tpl);
    }

    let mut inserted = 0u64;
    for (user_id, sev_map) in per_user_by_sev {
        // Choose the first ordered severity that has non-empty template rules.
        let Some(template_rules) = severities
            .iter()
            .find_map(|sid| sev_map.get(sid).filter(|v| !v.is_empty()))
        else {
            continue;
        };
        let covered = per_user_covered_sevs.get(&user_id);
        for &target_sev in severities {
            if covered.is_some_and(|set| set.contains(&target_sev)) {
                continue;
            }
            for tpl in template_rules {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "UserNotificationRule" (
                           "_id", "version", "projectId", "userId", "ruleType", "{sev_col}",
                           "notifyAfterMinutes", "repeatEveryMinutes", "pushNotificationLevel",
                           "isOptOut",
                           "userEmailId", "userSmsId", "userCallId", "userPushId",
                           "userWhatsAppId", "userTelegramId", "userSlackId",
                           "userMicrosoftTeamsId", "userMattermostId",
                           "userWebhookId", "customNotificationChannelId",
                           "createdByActorType", "createdAt", "updatedAt"
                       ) VALUES (
                           $1, 1, $2, $3, $4, $5,
                           $6, $7, COALESCE($8, 'Critical'),
                           FALSE,
                           $9, $10, $11, $12,
                           $13, $14, $15,
                           $16, $17,
                           $18, $19,
                           'System', NOW(), NOW()
                       )"#
                )))
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(user_id)
                .bind(rule_type)
                .bind(target_sev)
                .bind(tpl.notify_after_minutes)
                .bind(tpl.repeat_every_minutes)
                .bind(tpl.push_level.as_deref())
                .bind(tpl.user_email_id)
                .bind(tpl.user_sms_id)
                .bind(tpl.user_call_id)
                .bind(tpl.user_push_id)
                .bind(tpl.user_whatsapp_id)
                .bind(tpl.user_telegram_id)
                .bind(tpl.user_slack_id)
                .bind(tpl.user_teams_id)
                .bind(tpl.user_mattermost_id)
                .bind(tpl.user_webhook_id)
                .bind(tpl.custom_channel_id)
                .execute(pool)
                .await
                .map_err(db_err)?;
                inserted = inserted.saturating_add(1);
            }
        }
    }

    Ok(inserted)
}

/// Runs `OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities` across active projects.
pub async fn run_backfill_notification_rules_for_new_severities(
    pool: &PgPool,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    if has_passed() {
        return Ok(0);
    }
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId"
           FROM "OnCallDutyPolicy"
           WHERE "deletedAt" IS NULL AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY "projectId" ASC
           LIMIT 500"#,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut total = 0u64;
    for pid in project_ids {
        if has_passed() {
            break;
        }
        total = total.saturating_add(backfill_notification_rules_for_project(pool, pid).await?);
    }
    Ok(total)
}

/// Runs `OnCallDutyPolicy:WeeklyReadinessDigest`: finds responders on active on-call policies
/// who have zero verified contact methods and emails project owners a readiness summary
/// (`#14414` Finding 7). Sends nothing for projects where every responder is reachable.
pub async fn run_weekly_readiness_digest(
    pool: &PgPool,
    mail_service: Option<&Arc<MailService>>,
    public_base_url: &str,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    if has_passed() {
        return Ok(0);
    }
    let Some(mail) = mail_service else {
        return Ok(0);
    };

    let projects: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT DISTINCT p."_id", p."name"
           FROM "Project" p
           INNER JOIN "OnCallDutyPolicy" pol
             ON pol."projectId" = p."_id"
            AND pol."deletedAt" IS NULL
            AND COALESCE(pol."isArchived", FALSE) = FALSE
           WHERE p."deletedAt" IS NULL
           ORDER BY p."_id" ASC
           LIMIT 500"#,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut emails_sent = 0u64;
    for (project_id, project_name) in projects {
        if has_passed() {
            break;
        }
        // Gather distinct responders across direct escalation rule users, teams, and schedules.
        let responder_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT uid FROM (
                   SELECT u."userId" AS uid
                   FROM "OnCallDutyPolicyEscalationRuleUser" u
                   INNER JOIN "OnCallDutyPolicy" p ON p."_id" = u."onCallDutyPolicyId"
                   WHERE u."projectId" = $1 AND u."deletedAt" IS NULL
                     AND p."deletedAt" IS NULL AND COALESCE(p."isArchived", FALSE) = FALSE
                   UNION
                   SELECT tm."userId" AS uid
                   FROM "OnCallDutyPolicyEscalationRuleTeam" rt
                   INNER JOIN "OnCallDutyPolicy" p ON p."_id" = rt."onCallDutyPolicyId"
                   INNER JOIN "TeamMember" tm ON tm."teamId" = rt."teamId"
                   WHERE rt."projectId" = $1 AND rt."deletedAt" IS NULL
                     AND p."deletedAt" IS NULL AND COALESCE(p."isArchived", FALSE) = FALSE
                     AND tm."deletedAt" IS NULL AND tm."hasAcceptedInvitation" = TRUE
                   UNION
                   SELECT lu."userId" AS uid
                   FROM "OnCallDutyPolicyEscalationRuleSchedule" rs
                   INNER JOIN "OnCallDutyPolicy" p ON p."_id" = rs."onCallDutyPolicyId"
                   INNER JOIN "OnCallDutyPolicyScheduleLayerUser" lu
                     ON lu."onCallDutyPolicyScheduleId" = rs."onCallDutyPolicyScheduleId"
                   WHERE rs."projectId" = $1 AND rs."deletedAt" IS NULL
                     AND p."deletedAt" IS NULL AND COALESCE(p."isArchived", FALSE) = FALSE
                     AND lu."deletedAt" IS NULL
               ) sub"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;

        if responder_ids.is_empty() {
            continue;
        }

        let mut unreachable_names: Vec<String> = Vec::new();
        for uid in responder_ids {
            let has_verified: bool = sqlx::query_scalar(
                r#"SELECT
                       EXISTS(SELECT 1 FROM "UserEmail" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                    OR EXISTS(SELECT 1 FROM "UserSMS" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                    OR EXISTS(SELECT 1 FROM "UserCall" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                    OR EXISTS(SELECT 1 FROM "UserPush" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                    OR EXISTS(SELECT 1 FROM "UserWhatsApp" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                    OR EXISTS(SELECT 1 FROM "UserTelegram" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                    OR EXISTS(SELECT 1 FROM "UserSlack" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                    OR EXISTS(SELECT 1 FROM "UserMicrosoftTeams" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                    OR EXISTS(SELECT 1 FROM "UserMattermost" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL)
                    OR EXISTS(SELECT 1 FROM "UserWebhook" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL)"#,
            )
            .bind(project_id)
            .bind(uid)
            .fetch_one(pool)
            .await
            .unwrap_or(true);
            if !has_verified {
                let label: String = sqlx::query_scalar::<_, Option<String>>(
                    r#"SELECT COALESCE(NULLIF(BTRIM("name"), ''), "email")
                       FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(uid)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .flatten()
                .unwrap_or_else(|| uid.to_string());
                unreachable_names.push(label);
            }
        }

        if unreachable_names.is_empty() {
            continue;
        }
        unreachable_names.sort();

        // Notify project owners (members of teams with ProjectOwner permission).
        let owner_emails: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT DISTINCT u."_id", u."email"
               FROM "TeamMember" tm
               INNER JOIN "TeamPermission" tp ON tp."teamId" = tm."teamId" AND tp."deletedAt" IS NULL
               INNER JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1
                 AND tm."deletedAt" IS NULL
                 AND tm."hasAcceptedInvitation" = TRUE
                 AND tp."permission" = 'ProjectOwner'
                 AND u."email" IS NOT NULL
                 AND BTRIM(u."email") <> ''"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let readiness_url = format!(
            "{}/dashboard/{}/on-call-duty/policies",
            public_base_url.trim_end_matches('/'),
            project_id
        );
        let list_html: String = unreachable_names
            .iter()
            .map(|n| format!("<li>{}</li>", escape_html(n)))
            .collect();
        let subject = format!(
            "Weekly on-call readiness digest for {}: {} responder(s) unreachable",
            project_name,
            unreachable_names.len()
        );
        let body = format!(
            "<p>The following on-call responder(s) in <strong>{}</strong> have no verified notification method configured and cannot be paged:</p><ul>{}</ul><p><a href=\"{}\">Review on-call policies</a></p>",
            escape_html(&project_name),
            list_html,
            escape_html(&readiness_url),
        );

        for (owner_id, email) in owner_emails {
            if send_simple_email(
                mail,
                &email,
                &subject,
                &body,
                Some(&project_id.to_string()),
                Some(&owner_id.to_string()),
            )
            .await
            {
                emails_sent = emails_sent.saturating_add(1);
            }
        }
    }

    Ok(emails_sent)
}

async fn lookup_user_notification_email(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Option<String> {
    let verified: Option<String> = sqlx::query_scalar(
        r#"SELECT "email" FROM "UserEmail"
           WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = TRUE AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    if let Some(addr) = verified.filter(|s| !s.trim().is_empty()) {
        return Some(addr);
    }
    sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .filter(|s| !s.trim().is_empty())
}

async fn send_simple_email(
    mail: &Arc<MailService>,
    to_email: &str,
    subject: &str,
    html_body: &str,
    project_id: Option<&str>,
    user_id: Option<&str>,
) -> bool {
    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(subject));
    vars.insert("message".to_string(), json!(html_body));
    let email = OutgoingEmail {
        to_email: to_email.to_string(),
        envelope: EmailEnvelope {
            subject: subject.to_string(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            ..EmailEnvelope::default()
        },
        ..OutgoingEmail::default()
    };
    let options = EmailSendOptions {
        project_id: project_id.map(str::to_string),
        about: EmailAbout {
            user_id: user_id.map(str::to_string),
            ..EmailAbout::default()
        },
        ..EmailSendOptions::default()
    };
    mail.send(&email, &options).await.is_ok()
}

fn db_err(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, "schedule_roster job database error");
    DomainError::ServiceUnavailable(
        "Your request could not be completed right now. Please try again in a few minutes."
            .to_string(),
    )
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}
