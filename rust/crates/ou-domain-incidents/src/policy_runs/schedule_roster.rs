//! Production executors for schedule roster refresh, shift reminders, layer-change
//! announcements, notification-rule severity backfill, and weekly on-call readiness digests
//! (`#14414` Finding 7, `#14417` Finding 1, `#14397` Finding 4).

use crate::schedule_math::{LayerInput, ScheduleResolution, UserOverrideRecord};
use crate::state::{DomainError, OnCallStore, OnCallTimeLogRecord};
use chrono::{DateTime, Duration, Utc};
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

const SCHEDULE_BATCH_LIMIT: i64 = 200;
const SHIFT_REMINDER_BATCH_LIMIT: i64 = 200;
const STALE_REMINDER_CLAIM_MINUTES: i64 = 10;

/// Recomputes one `OnCallDutyPolicySchedule`'s full roster snapshot at `now`, persists all
/// roster columns (`currentUserIdOnRoster`, `nextUserIdOnRoster`, `rosterStartAt`,
/// `rosterHandoffAt`, `rosterNextStartAt`, `rosterNextHandoffAt`, `rosterTurnKey`,
/// `rosterOffHoursUntil`, clearing `rosterRefreshDueAt`), reconciles `OnCallDutyPolicyTimeLog`
/// rows when the active responder changes (`#14397` Finding 4), and sends handoff emails when
/// `notify_handoff` is true (`#14417` Finding 1).
pub async fn refresh_one_schedule_roster(
    pool: &PgPool,
    oncall_store: &dyn OnCallStore,
    schedule_id: &str,
    now: DateTime<Utc>,
    mail_service: Option<&Arc<MailService>>,
    public_base_url: &str,
    notify_handoff: bool,
) -> Result<bool, DomainError> {
    let Some(schedule) = oncall_store.get_schedule(schedule_id).await? else {
        return Ok(false);
    };
    let prev_current: Option<String> = schedule.current_user_id_on_roster.clone();
    let prev_next: Option<String> = schedule.next_user_id_on_roster.clone();

    let mut layer_inputs = Vec::with_capacity(schedule.layers.len());
    for layer in &schedule.layers {
        let mut users = layer.layer_users.clone();
        users.sort_by(|a, b| a.order.cmp(&b.order).then(a.id.cmp(&b.id)));
        let user_ids: Vec<String> = users.into_iter().map(|u| u.user_id).collect();
        let holidays = if let Some(cal_id) = layer.holiday_calendar_id.as_deref() {
            oncall_store
                .get_holiday_calendar(cal_id)
                .await?
                .filter(|c| c.project_id.eq_ignore_ascii_case(&schedule.project_id))
                .map(|c| c.holidays)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut config = layer.config.clone();
        if config.timezone.is_none() {
            config.timezone = schedule.timezone.clone();
        }
        layer_inputs.push(LayerInput {
            layer_id: layer.id.clone(),
            priority: layer.order,
            config,
            users: user_ids,
            holidays,
        });
    }

    let active_overrides: Vec<UserOverrideRecord> = oncall_store
        .list_overrides(&schedule.project_id)
        .await?
        .into_iter()
        .map(|o| o.record)
        .collect();

    let snapshot = ScheduleResolution::roster_snapshot(
        &layer_inputs,
        &active_overrides,
        None,
        schedule.covers_only_active_hours,
        now,
    );

    oncall_store
        .refresh_schedule_roster_snapshot(&schedule.id, &snapshot, false)
        .await?;

    // Reconcile OnCallDutyPolicyTimeLog whenever the on-call responder changes (#14397 Finding 4).
    if prev_current != snapshot.current_user_id {
        // Somebody else is on call now: the Slack user groups and Microsoft
        // Teams tags that follow this schedule take them, at the user group
        // job's next minute (Node's `requestSyncForSchedules`).
        if let Ok(id) = Uuid::parse_str(&schedule.id) {
            ou_notifications::workspace_user_groups::request_sync_for_schedules(pool, &[id]).await;
        }
        if let Some(ref outgoing_uid) = prev_current {
            close_open_schedule_time_logs(
                pool,
                &schedule.project_id,
                &schedule.id,
                outgoing_uid,
                now,
            )
            .await;
        }
        if let Some(ref incoming_uid) = snapshot.current_user_id {
            open_schedule_time_log(
                oncall_store,
                pool,
                &schedule.project_id,
                &schedule.id,
                incoming_uid,
                now,
            )
            .await;
        }

        if notify_handoff {
            if let Some(mail) = mail_service {
                let schedule_url = format!(
                    "{}/dashboard/{}/on-call-duty/schedules/{}",
                    public_base_url.trim_end_matches('/'),
                    schedule.project_id,
                    schedule.id
                );
                if let Some(ref incoming_uid) = snapshot.current_user_id {
                    send_roster_change_email(
                        pool,
                        mail,
                        &schedule.project_id,
                        incoming_uid,
                        "When user is on-call",
                        &format!("You are now on-call for {}", schedule.name),
                        &format!(
                            "Your on-call shift on schedule \"{}\" has started.",
                            schedule.name
                        ),
                        &schedule_url,
                    )
                    .await;
                }
                if let Some(ref outgoing_uid) = prev_current {
                    send_roster_change_email(
                        pool,
                        mail,
                        &schedule.project_id,
                        outgoing_uid,
                        "When user is no longer active on-call",
                        &format!("Your on-call shift for {} has ended", schedule.name),
                        &format!(
                            "You are no longer the active responder on schedule \"{}\".",
                            schedule.name
                        ),
                        &schedule_url,
                    )
                    .await;
                }
            }
        }
    }

    if notify_handoff && prev_next != snapshot.next_user_id {
        if let (Some(mail), Some(ref next_uid)) = (mail_service, &snapshot.next_user_id) {
            let schedule_url = format!(
                "{}/dashboard/{}/on-call-duty/schedules/{}",
                public_base_url.trim_end_matches('/'),
                schedule.project_id,
                schedule.id
            );
            send_roster_change_email(
                pool,
                mail,
                &schedule.project_id,
                next_uid,
                "When user is next on-call",
                &format!("You are next on-call for {}", schedule.name),
                &format!(
                    "You are scheduled next on-call for schedule \"{}\".",
                    schedule.name
                ),
                &schedule_url,
            )
            .await;
        }
    }

    Ok(true)
}

async fn close_open_schedule_time_logs(
    pool: &PgPool,
    project_id: &str,
    schedule_id: &str,
    user_id: &str,
    now: DateTime<Utc>,
) {
    let (Ok(proj_uuid), Ok(sched_uuid), Ok(user_uuid)) = (
        Uuid::parse_str(project_id),
        Uuid::parse_str(schedule_id),
        Uuid::parse_str(user_id),
    ) else {
        return;
    };
    if let Err(err) = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyTimeLog"
           SET "endsAt" = $4,
               "updatedAt" = NOW()
           WHERE "projectId" = $1
             AND "onCallDutyPolicyScheduleId" = $2
             AND "userId" = $3
             AND "endsAt" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(proj_uuid)
    .bind(sched_uuid)
    .bind(user_uuid)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            schedule_id = %sched_uuid,
            user_id = %user_uuid,
            error = %err,
            "Failed closing OnCallDutyPolicyTimeLog on roster handoff"
        );
    }
}

async fn open_schedule_time_log(
    oncall_store: &dyn OnCallStore,
    pool: &PgPool,
    project_id: &str,
    schedule_id: &str,
    user_id: &str,
    now: DateTime<Utc>,
) {
    let (Ok(proj_uuid), Ok(sched_uuid), Ok(user_uuid)) = (
        Uuid::parse_str(project_id),
        Uuid::parse_str(schedule_id),
        Uuid::parse_str(user_id),
    ) else {
        return;
    };
    let already_open: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "OnCallDutyPolicyTimeLog"
               WHERE "projectId" = $1
                 AND "onCallDutyPolicyScheduleId" = $2
                 AND "userId" = $3
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(proj_uuid)
    .bind(sched_uuid)
    .bind(user_uuid)
    .fetch_one(pool)
    .await
    .unwrap_or(false);
    if already_open {
        return;
    }

    let policy_id: Option<String> = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "onCallDutyPolicyId"
           FROM "OnCallDutyPolicyEscalationRuleSchedule"
           WHERE "projectId" = $1
             AND "onCallDutyPolicyScheduleId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(proj_uuid)
    .bind(sched_uuid)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .map(|u| u.to_string());

    let _ = oncall_store
        .upsert_time_log(OnCallTimeLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            on_call_duty_policy_id: policy_id,
            user_id: user_id.to_string(),
            starts_at: now,
            ends_at: None,
        })
        .await;
    // Also record schedule attribution on the new row in PostgreSQL when schedule_id is valid.
    if let Err(err) = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyTimeLog"
           SET "onCallDutyPolicyScheduleId" = $4
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "startsAt" = $3
             AND "onCallDutyPolicyScheduleId" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(proj_uuid)
    .bind(user_uuid)
    .bind(now)
    .bind(sched_uuid)
    .execute(pool)
    .await
    {
        tracing::error!(
            schedule_id = %sched_uuid,
            user_id = %user_uuid,
            error = %err,
            "Failed attributing OnCallDutyPolicyTimeLog to schedule"
        );
    }
}

/// Runs `OnCallDutySchedule:RefreshHandoffTime` across every schedule due for recomputation
/// (`rosterHandoffAt <= now`, `rosterNextStartAt <= now`, `rosterRefreshDueAt <= now`, or
/// uninitialized `currentUserIdOnRoster IS NULL`).
pub async fn run_refresh_handoff_time(
    pool: &PgPool,
    oncall_store: &dyn OnCallStore,
    mail_service: Option<&Arc<MailService>>,
    public_base_url: &str,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    if has_passed() {
        return Ok(0);
    }
    let due_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "OnCallDutyPolicySchedule"
           WHERE "deletedAt" IS NULL
             AND (
                 "rosterHandoffAt" <= $1
                 OR "rosterNextStartAt" <= $1
                 OR "rosterRefreshDueAt" <= $1
                 OR ("rosterHandoffAt" IS NULL AND "rosterNextStartAt" IS NULL)
             )
           ORDER BY COALESCE("rosterHandoffAt", "rosterNextStartAt", "updatedAt") ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(SCHEDULE_BATCH_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut refreshed = 0u64;
    for schedule_id in due_ids {
        if has_passed() {
            break;
        }
        if refresh_one_schedule_roster(
            pool,
            oncall_store,
            &schedule_id.to_string(),
            now,
            mail_service,
            public_base_url,
            true,
        )
        .await
        .unwrap_or(false)
        {
            refreshed = refreshed.saturating_add(1);
        }
    }
    Ok(refreshed)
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

/// Runs `OnCallDutySchedule:TellLayerChanges`: processes schedules whose `rosterRefreshDueAt`
/// quiet period has elapsed, refreshes their roster snapshots, and notifies affected responders.
pub async fn run_tell_layer_changes(
    pool: &PgPool,
    oncall_store: &dyn OnCallStore,
    mail_service: Option<&Arc<MailService>>,
    public_base_url: &str,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    if has_passed() {
        return Ok(0);
    }
    let due_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "OnCallDutyPolicySchedule"
           WHERE "deletedAt" IS NULL
             AND "rosterRefreshDueAt" IS NOT NULL
             AND "rosterRefreshDueAt" <= $1
           ORDER BY "rosterRefreshDueAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(SCHEDULE_BATCH_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut handled = 0u64;
    for schedule_id in due_ids {
        if has_passed() {
            break;
        }
        if refresh_one_schedule_roster(
            pool,
            oncall_store,
            &schedule_id.to_string(),
            now,
            mail_service,
            public_base_url,
            true,
        )
        .await
        .unwrap_or(false)
        {
            handled = handled.saturating_add(1);
        }
    }
    Ok(handled)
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

#[allow(clippy::too_many_arguments)]
async fn send_roster_change_email(
    pool: &PgPool,
    mail: &Arc<MailService>,
    project_id: &str,
    user_id: &str,
    setting_event_type: &str,
    subject: &str,
    sentence: &str,
    schedule_url: &str,
) {
    let (Ok(proj_uuid), Ok(user_uuid)) = (Uuid::parse_str(project_id), Uuid::parse_str(user_id))
    else {
        return;
    };
    // Respect UserNotificationSetting if the user configured it (default true if no row).
    let wants_email: Option<bool> = sqlx::query_scalar(
        r#"SELECT "alertByEmail"
           FROM "UserNotificationSetting"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "eventType" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(proj_uuid)
    .bind(user_uuid)
    .bind(setting_event_type)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    if wants_email == Some(false) {
        return;
    }

    let Some(email) = lookup_user_notification_email(pool, proj_uuid, user_uuid).await else {
        return;
    };
    let html = format!(
        "<p>{}</p><p><a href=\"{}\">Open schedule in OneUptime</a></p>",
        escape_html(sentence),
        escape_html(schedule_url),
    );
    let _ = send_simple_email(
        mail,
        &email,
        subject,
        &html,
        Some(project_id),
        Some(user_id),
    )
    .await;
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
