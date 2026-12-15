//! Default `UserNotificationSetting`, verified `UserEmail`, default
//! `UserNotificationRule`, and default 24h `UserOnCallShiftReminder` seeding
//! when a user joins a project or verifies their email (`#14336`, matching
//! Node's `TeamMemberService.addDefaultNotificationSettingsAndRules`,
//! `UserNotificationSettingService.addDefaultNotificationSettingsForUser`,
//! and `UserService.onUpdateSuccess`).

use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, PgService};
use serde_json::{json, Map, Value};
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

/// Default on-call rule types seeded for a user's initial verified email address.
const DEFAULT_ON_CALL_RULE_TYPES: [&str; 4] = [
    "When incident on-call policy is executed",
    "When incident episode on-call policy is executed",
    "When alert on-call policy is executed",
    "When alert episode on-call policy is executed",
];

/// Default shift reminder lead time (24 hours = 1440 minutes).
const DEFAULT_SHIFT_REMINDER_MINUTES: i32 = 1440;

/// Idempotently seeds verified `UserEmail`, default `UserNotificationRule` rows,
/// default 24h `UserOnCallShiftReminder`, and all 55 default `UserNotificationSetting`
/// rows for `(project_id, user_id)` in PostgreSQL.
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

    let mut tx = pool.begin().await?;
    let lock_key = format!("default-notif-settings:{project_id}:{user_id}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(&lock_key)
        .execute(&mut *tx)
        .await?;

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

    // 2. Ensure default `UserNotificationRule` rows exist for that email (if none exist yet).
    let has_rules: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "UserNotificationRule"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    if !has_rules {
        for rule_type in DEFAULT_ON_CALL_RULE_TYPES {
            sqlx::query(
                r#"INSERT INTO "UserNotificationRule"
                   ("_id", "version", "projectId", "userId", "userEmailId",
                    "ruleType", "notifyAfterMinutes", "createdByActorType",
                    "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, 0, 'System', NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(user_id)
            .bind(email_id)
            .bind(rule_type)
            .execute(&mut *tx)
            .await?;
        }
    }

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
    Ok(inserted)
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

/// Service-layer equivalent of [`seed_default_notification_settings_for_user`]
/// for `ModelHooks` that only hold a [`PgService`] reference.
pub async fn seed_default_notification_settings_via_service(
    service: &PgService,
    project_id: &str,
    user_id: &str,
) -> Result<u64, ou_db_pg::DbError> {
    let (Some(user_table), Some(email_table), Some(setting_table), Some(rule_table)) = (
        find_table("User"),
        find_table("UserEmail"),
        find_table("UserNotificationSetting"),
        find_table("UserNotificationRule"),
    ) else {
        return Ok(0);
    };

    let mut root = InteractionProps::root();
    root.ignore_hooks = true;

    let mut user_q = Map::new();
    user_q.insert("_id".to_string(), Value::String(user_id.to_string()));
    let mut user_sel = Map::new();
    user_sel.insert("email".to_string(), Value::Bool(true));
    user_sel.insert("isEmailVerified".to_string(), Value::Bool(true));
    let users = service
        .find_by(
            user_table,
            user_q,
            Some(&user_sel),
            None,
            0,
            1,
            &root,
            false,
        )
        .await?;
    let Some(user_row) = users.rows.first() else {
        return Ok(0);
    };
    let is_verified = user_row.get("isEmailVerified") == Some(&Value::Bool(true));
    let email = user_row
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (true, Some(email)) = (is_verified, email) else {
        return Ok(0);
    };

    // 1. Ensure verified `UserEmail`
    let mut email_q = Map::new();
    email_q.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    email_q.insert("userId".to_string(), Value::String(user_id.to_string()));
    email_q.insert("email".to_string(), Value::String(email.to_string()));
    let mut id_sel = Map::new();
    id_sel.insert("_id".to_string(), Value::Bool(true));
    let existing_emails = service
        .find_by(
            email_table,
            email_q,
            Some(&id_sel),
            None,
            0,
            1,
            &root,
            false,
        )
        .await?;
    let email_id = if let Some(id) = existing_emails
        .rows
        .first()
        .and_then(|r| r.get("_id"))
        .and_then(Value::as_str)
    {
        id.to_string()
    } else {
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id));
        data.insert("userId".to_string(), json!(user_id));
        data.insert("email".to_string(), json!(email));
        data.insert("isVerified".to_string(), json!(true));
        data.insert("verificationCode".to_string(), json!(""));
        let created = service.create(email_table, data, &root, Vec::new()).await?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };

    // 2. Ensure default `UserNotificationRule` rows if none exist
    if !email_id.is_empty() {
        let mut rq = Map::new();
        rq.insert("projectId".to_string(), json!(project_id));
        rq.insert("userId".to_string(), json!(user_id));
        let existing_rules = service.count_by(rule_table, rq, None, &root, false).await?;
        if existing_rules.count == 0 {
            for rule_type in DEFAULT_ON_CALL_RULE_TYPES {
                let mut data = Map::new();
                data.insert("projectId".to_string(), json!(project_id));
                data.insert("userId".to_string(), json!(user_id));
                data.insert("userEmailId".to_string(), json!(email_id));
                data.insert("ruleType".to_string(), json!(rule_type));
                data.insert("notifyAfterMinutes".to_string(), json!(0));
                let _ = service.create(rule_table, data, &root, Vec::new()).await;
            }
        }
    }

    // 3. Ensure default 24h `UserOnCallShiftReminder`
    if let Some(rem_table) = find_table("UserOnCallShiftReminder") {
        let mut q = Map::new();
        q.insert("projectId".to_string(), json!(project_id));
        q.insert("userId".to_string(), json!(user_id));
        let existing_rem = service.count_by(rem_table, q, None, &root, false).await?;
        if existing_rem.count == 0 {
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(project_id));
            data.insert("userId".to_string(), json!(user_id));
            data.insert(
                "minutesBeforeShift".to_string(),
                json!(DEFAULT_SHIFT_REMINDER_MINUTES),
            );
            let _ = service.create(rem_table, data, &root, Vec::new()).await;
        }
    }

    // 4. Insert any missing default `UserNotificationSetting` rows
    let mut existing_q = Map::new();
    existing_q.insert("projectId".to_string(), json!(project_id));
    existing_q.insert("userId".to_string(), json!(user_id));
    let mut ev_sel = Map::new();
    ev_sel.insert("eventType".to_string(), Value::Bool(true));
    let existing = service
        .find_by(
            setting_table,
            existing_q,
            Some(&ev_sel),
            None,
            0,
            200,
            &root,
            false,
        )
        .await?;
    let existing_events: std::collections::HashSet<String> = existing
        .rows
        .iter()
        .filter_map(|r| {
            r.get("eventType")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();

    let mut inserted = 0u64;
    for &(event_type, alert_by_push) in DEFAULT_NOTIFICATION_SETTING_EVENTS {
        if existing_events.contains(event_type) {
            continue;
        }
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id));
        data.insert("userId".to_string(), json!(user_id));
        data.insert("eventType".to_string(), json!(event_type));
        data.insert("alertByEmail".to_string(), json!(true));
        data.insert("alertByPush".to_string(), json!(alert_by_push));
        if service
            .create(setting_table, data, &root, Vec::new())
            .await
            .is_ok()
        {
            inserted = inserted.saturating_add(1);
        }
    }

    Ok(inserted)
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
