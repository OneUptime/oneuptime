//! Default `UserNotificationSetting`, verified `UserEmail`, default
//! `UserNotificationRule`, and default 24h `UserOnCallShiftReminder` seeding
//! when a user joins a project or verifies their email (`#14336`, matching
//! Node's `TeamMemberService.addDefaultNotificationSettingsAndRules`,
//! `UserNotificationSettingService.addDefaultNotificationSettingsForUser`,
//! `UserNotificationRuleService.addDefaultNotificationRuleForUser`,
//! and `UserService.onUpdateSuccess`).

use crate::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method_with_options, default_steps,
    insert_default_rules, lock_defaults, DefaultLadderSource, VerifiedNotificationMethod,
};
use ou_db_pg::{DbError, PgService};
use sqlx::PgPool;
use uuid::Uuid;

/// Exact 55 default `UserNotificationSetting.eventType` rows seeded when a
/// verified user joins a project (`(event_type, alert_by_push)`).
/// Every entry sets `alertByEmail = TRUE`; the 12 marked `true` also set
/// `alertByPush = TRUE`.
pub const DEFAULT_NOTIFICATION_SETTING_EVENTS: &[(&str, bool)] = &[
    // Incident (4)
    (
        "Send incident created notification when I am the owner of the incident",
        false,
    ),
    (
        "Send incident state changed notification when I am the owner of the incident",
        false,
    ),
    (
        "Send reminder notification when an incident I own is still open",
        false,
    ),
    (
        "Send notification when an incident I own misses an SLA deadline",
        false,
    ),
    // Alert (3)
    (
        "Send alert created notification when I am the owner of the alert",
        false,
    ),
    (
        "Send alert state changed notification when I am the owner of the alert",
        false,
    ),
    (
        "Send reminder notification when an alert I own is still open",
        false,
    ),
    // Alert Episodes (3)
    (
        "Send alert episode created notification when I am the owner of the alert episode",
        false,
    ),
    (
        "Send alert episode state changed notification when I am the owner of the alert episode",
        false,
    ),
    (
        "Send notification when a new alert is added to an alert episode I own",
        false,
    ),
    // Incident Episodes (3)
    (
        "Send incident episode created notification when I am the owner of the incident episode",
        false,
    ),
    (
        "Send incident episode state changed notification when I am the owner of the incident episode",
        false,
    ),
    (
        "Send notification when a new incident is added to an incident episode I own",
        false,
    ),
    // Monitor (2)
    (
        "Send monitor notification when no probes are monitoring the monitor",
        false,
    ),
    (
        "Send monitor notification when probe status changes",
        false,
    ),
    // On-Call (6)
    ("When user is on-call roster", false),
    ("When user is added to on-call policy", false),
    ("When user is removed from on-call policy", false),
    ("When user is no longer active on on-call roster", false),
    ("Before user's on-call shift starts", true),
    ("User's upcoming on-call shift is reassigned", true),
    // Probe (3)
    (
        "Send notification when I am added as a owner to the probe",
        false,
    ),
    (
        "Send probe status changed notification when I am the owner of the probe",
        false,
    ),
    (
        "Send notification when a custom probe I own falls a major release behind OneUptime",
        false,
    ),
    // Scheduled Maintenance (1)
    (
        "Send reminder notification when a scheduled maintenance event I own is still not complete",
        false,
    ),
    // SLO (2)
    (
        "Send SLO status change notification when I am the owner of the SLO",
        false,
    ),
    (
        "Send notification when I am added as a owner to the SLO",
        false,
    ),
    // Data Owner (3)
    (
        "Send notification when I am added as an owner of a table",
        false,
    ),
    (
        "Send notification when I am added as an owner of a pipeline",
        false,
    ),
    (
        "Send notification when I am added as an owner of a data store",
        false,
    ),
    // Resource Owner (11)
    (
        "Send notification when I am added as an owner of a service or infrastructure",
        false,
    ),
    (
        "Send notification when the API token of an XCP-ng connection reading my pools is about to expire",
        false,
    ),
    (
        "Send notification when I am added as an owner of a dashboard",
        false,
    ),
    (
        "Send notification when I am added as an owner of a workflow",
        false,
    ),
    (
        "Send notification when I am added as an owner of a runbook",
        false,
    ),
    (
        "Send notification when I am added as an owner of a runner",
        false,
    ),
    (
        "Send runner status changed notification when I am the owner of the runner",
        false,
    ),
    (
        "Send notification when I am added as an owner of a monitor group",
        false,
    ),
    (
        "Send notification when I am added as an owner of an on-call policy",
        false,
    ),
    (
        "Send notification when I am added as an owner of an on-call schedule",
        false,
    ),
    (
        "Send notification when I am added as an owner of an incoming call policy",
        false,
    ),
    // Incoming Call (1)
    (
        "Send missed call notification when I am the owner of the incoming call policy",
        false,
    ),
    // Security Case (7, all [+push])
    (
        "Send notification when a security case opens or rises to my chosen priority",
        true,
    ),
    (
        "Send notification when a security case is assigned to me or to a team I am on",
        true,
    ),
    (
        "Send notification when a playbook step on a security case is waiting for my approval",
        true,
    ),
    (
        "Send notification when a security case is about to miss, or misses, a response target",
        true,
    ),
    (
        "Send notification when a task on a security case is assigned to me",
        true,
    ),
    (
        "Send notification when a step of a security case I am on stops holding",
        true,
    ),
    (
        "Send notification when OneUptime AI hands a security case to people",
        true,
    ),
    // Security Hunt (1, [+push])
    (
        "Send notification when a scheduled hunt that names me or my team finds security events",
        true,
    ),
    // Cloud Budget (1)
    (
        "Send notification when a cloud budget that names me or my team passes a threshold",
        false,
    ),
    // Exception (1)
    (
        "Send notification when an exception is assigned to me or to a team I am on",
        false,
    ),
    // Postmortem Mention (1, [+push])
    (
        "Send notification when someone mentions me in a postmortem",
        true,
    ),
    // Public Note Approval (2: requested [+push], decided [email])
    (
        "Send notification when a public note is waiting for my approval",
        true,
    ),
    (
        "Send notification when a public note I sent for approval is approved or rejected",
        false,
    ),
];

/// Default shift reminder lead time (24 hours = 1440 minutes).
const DEFAULT_SHIFT_REMINDER_MINUTES: i32 = 1440;

/// Idempotently seeds verified `UserEmail`, its default `UserNotificationRule` rows,
/// default 24h `UserOnCallShiftReminder`, and all 55 default `UserNotificationSetting`
/// rows for `(project_id, user_id)` in PostgreSQL, then the rules of every custom
/// channel that pages everyone. Answers how many settings it wrote.
///
/// Only seeds when `User.isEmailVerified = TRUE` and `User.email` is non-empty,
/// matching Node's `TeamMemberService.addDefaultNotificationSettingsAndRules`.
pub async fn seed_default_notification_settings_for_user(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let user_row: Option<(Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "email", COALESCE("isEmailVerified", FALSE)
           FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;

    let Some((Some(email), true)) = user_row else {
        return Ok(0);
    };
    let email = email.trim().to_string();
    if email.is_empty() {
        return Ok(0);
    }

    let steps = default_steps(
        pool,
        project_id,
        Some("Email"),
        DefaultLadderSource::ReadFromProject,
    )
    .await;

    let mut tx = pool.begin().await?;
    lock_defaults(&mut tx, project_id, user_id).await?;

    // 1. Ensure verified `UserEmail` row exists for (projectId, userId, email).
    let existing_email_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "UserEmail"
           WHERE "projectId" = $1 AND "userId" = $2 AND LOWER("email") = LOWER($3)
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(&email)
    .fetch_optional(&mut *tx)
    .await?;

    let email_id = match existing_email_id {
        Some(id) => id,
        None => {
            let new_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "UserEmail"
                   ("_id", "version", "projectId", "userId", "email",
                    "isVerified", "verificationCode", "createdByActorType",
                    "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, TRUE, '', 'System', NOW(), NOW())"#,
            )
            .bind(new_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&email)
            .execute(&mut *tx)
            .await?;
            new_id
        }
    };

    // 2. The address is in the person's rules for every severity, and in the shift rules.
    insert_default_rules(
        &mut tx,
        project_id,
        user_id,
        VerifiedNotificationMethod::Email(email_id),
        &steps,
    )
    .await?;

    // 3. Ensure default 24h `UserOnCallShiftReminder` exists.
    sqlx::query(
        r#"INSERT INTO "UserOnCallShiftReminder"
           ("_id", "version", "projectId", "userId", "minutesBeforeShift",
            "createdByActorType", "createdAt", "updatedAt")
           SELECT $1, 1, $2, $3, $4, 'System', NOW(), NOW()
           WHERE NOT EXISTS (
               SELECT 1 FROM "UserOnCallShiftReminder"
               WHERE "projectId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(DEFAULT_SHIFT_REMINDER_MINUTES)
    .execute(&mut *tx)
    .await?;

    // 4. Insert all 55 default `UserNotificationSetting` rows idempotently.
    let mut inserted = 0u64;
    for &(event_type, alert_by_push) in DEFAULT_NOTIFICATION_SETTING_EVENTS {
        let res = sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "_id", "version", "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
                   "alertByWhatsApp", "alertByTelegram", "alertByWebhook",
                   "alertBySlack", "alertByMicrosoftTeams", "alertByMattermost",
                   "alertByCustomChannel", "createdByActorType", "createdAt", "updatedAt"
               )
               SELECT $1, 1, $2, $3, $4,
                      TRUE, FALSE, FALSE, $5,
                      FALSE, FALSE, FALSE,
                      FALSE, FALSE, FALSE,
                      FALSE, 'System', NOW(), NOW()
               WHERE NOT EXISTS (
                   SELECT 1 FROM "UserNotificationSetting"
                   WHERE "projectId" = $2 AND "userId" = $3
                     AND "eventType" = $4 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(event_type)
        .bind(alert_by_push)
        .execute(&mut *tx)
        .await?;
        inserted = inserted.saturating_add(res.rows_affected());
    }

    tx.commit().await?;
    add_custom_channels_paging_everyone(pool, project_id, user_id).await;
    Ok(inserted)
}

/// Adds every custom channel that pages everyone to the rules of somebody who joins, as it was
/// added to everybody else's when it began to (Node's `addCustomChannelsPagingEveryoneForUser`).
/// Whether a page reaches one is asked as it is sent, so that a license renewed later finds the
/// rules of those who joined meanwhile. A channel that cannot be added stops nobody from joining.
async fn add_custom_channels_paging_everyone(pool: &PgPool, project_id: Uuid, user_id: Uuid) {
    let channels: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT "_id" FROM "CustomNotificationChannel"
           WHERE "isEnabled" = TRUE AND "pageEveryoneByDefault" = TRUE AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(channels) => channels,
        Err(error) => {
            tracing::error!(%project_id, %user_id, %error, "the custom channels that page everyone could not be read");
            return;
        }
    };
    for channel in channels {
        let added = add_default_notification_rules_for_verified_method_with_options(
            pool,
            None,
            project_id,
            user_id,
            VerifiedNotificationMethod::CustomChannel(channel),
            DefaultLadderSource::ReadFromProject,
        )
        .await;
        if let Err(error) = added {
            tracing::error!(%project_id, %user_id, %channel, %error, "a custom channel was not added to the rules of somebody who joined");
        }
    }
}

/// Seeds default notification settings across every project where `user_id`
/// currently holds an accepted `"TeamMember"` row (used when a user verifies
/// their email after already accepting an invitation).
pub async fn seed_default_notification_settings_for_user_all_projects(
    pool: &PgPool,
    user_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId"
           FROM "TeamMember"
           WHERE "userId" = $1
             AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;

    let mut total = 0u64;
    for project_id in project_ids {
        total = total.saturating_add(
            seed_default_notification_settings_for_user(pool, project_id, user_id).await?,
        );
    }
    Ok(total)
}

/// [`seed_default_notification_settings_for_user`] for `ModelHooks`, which hold the
/// [`PgService`] of the database somebody joined a project in.
pub async fn seed_default_notification_settings_via_service(
    service: &PgService,
    project_id: &str,
    user_id: &str,
) -> Result<u64, DbError> {
    let (Some(pool), Ok(project_id), Ok(user_id)) = (
        service.primary_pool(),
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(user_id.trim()),
    ) else {
        return Ok(0);
    };
    seed_default_notification_settings_for_user(pool, project_id, user_id)
        .await
        .map_err(|error| DbError::Database(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_notification_setting_events_match_node_55_rows_and_12_push_rows() {
        assert_eq!(DEFAULT_NOTIFICATION_SETTING_EVENTS.len(), 55);
        let push_count = DEFAULT_NOTIFICATION_SETTING_EVENTS
            .iter()
            .filter(|(_, push)| *push)
            .count();
        assert_eq!(push_count, 12);
        let unique: std::collections::HashSet<&str> = DEFAULT_NOTIFICATION_SETTING_EVENTS
            .iter()
            .map(|(ev, _)| *ev)
            .collect();
        assert_eq!(unique.len(), 55, "every default eventType must be unique");
        assert!(unique
            .contains("Send incident created notification when I am the owner of the incident"));
        assert!(unique.contains("Send alert created notification when I am the owner of the alert"));
    }
}
