//! What a member of a project starts with (`#14336`): their account's address as a verified way to
//! reach them, the rules that page them there, a shift reminder 24 hours ahead, and their
//! notification settings. They get it as they join, or once their address is verified
//! ([`crate::member_set_up`]), matching Node's
//! `TeamMemberService.addDefaultNotificationSettingsAndRules`,
//! `UserNotificationSettingService.addDefaultNotificationSettingsForUser`,
//! `UserNotificationRuleService.addDefaultNotificationRuleForUser`,
//! and `UserService.onUpdateSuccess`.

use crate::user_notification_rule_defaults::{
    default_steps, insert_default_rules, lock_defaults, DefaultLadderSource,
    VerifiedNotificationMethod,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// The 56 default `UserNotificationSetting.eventType` rows seeded when a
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
    // Resource Owner (12)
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
        "Send notification when a workflow I own starts failing or works again",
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

/// The settings that say that somebody was given what a member starts with. Nothing else writes
/// these: the settings of other events are also given to whoever has none of them yet, by an
/// upgrade or with the first notice of such an event.
pub const SETTINGS_OF_WHO_IS_SET_UP: [&str; 4] = [
    "Send incident created notification when I am the owner of the incident",
    "Send incident state changed notification when I am the owner of the incident",
    "Send alert created notification when I am the owner of the alert",
    "Send alert state changed notification when I am the owner of the alert",
];

/// Where the ways are that somebody has to be paged, and which of the rows there are one: a rule
/// of theirs, or a method they verified. The rules of a custom channel that pages everyone are
/// everybody's.
const WAYS_TO_BE_PAGED: [(&str, &str); 11] = [
    (
        "UserNotificationRule",
        r#""customNotificationChannelId" IS NULL"#,
    ),
    ("UserEmail", r#""isVerified""#),
    ("UserSMS", r#""isVerified""#),
    ("UserCall", r#""isVerified""#),
    ("UserWhatsApp", r#""isVerified""#),
    ("UserTelegram", r#""isVerified""#),
    ("UserPush", r#""isVerified""#),
    ("UserSlack", r#""isVerified""#),
    ("UserMicrosoftTeams", r#""isVerified""#),
    ("UserMattermost", r#""isVerified""#),
    ("UserWebhook", "TRUE"),
];

/// When a member of a project is given what one starts with. The settings say who had it before
/// ([`SETTINGS_OF_WHO_IS_SET_UP`]): they are written with the rest, and nobody takes them away.
/// What such a member lacks of the rest, they removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Occasion {
    /// They join the project: they get all of it.
    Joined,
    /// Their account has a verified address, or another one. Who had the rest before gets the
    /// address and its rules, if they had no such method yet.
    AddressVerified,
    /// They have been in the project for longer. Who had it before gets nothing, and who was left
    /// without gets all of it: but no way to be paged where they have found one themselves.
    LeftWithout,
}

/// Writes in `conn`'s transaction what a member of a project starts with, as far as they lack it:
/// their account's address as a verified way to reach them, its rules and those of every custom
/// channel that pages everyone, the 24 hour shift reminder and the 56 settings. Answers how many
/// settings it wrote. Nothing while the account's address is not verified, matching Node's
/// `TeamMemberService.addDefaultNotificationSettingsAndRules`: it follows once it is.
pub(crate) async fn write_defaults(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
    occasion: Occasion,
) -> Result<u64, sqlx::Error> {
    // An address that is being verified is waited for, and one that is verified later waits for
    // this: whoever comes second finds what the first wrote.
    let account: Option<(Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "email", COALESCE("isEmailVerified", FALSE)
           FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           FOR SHARE"#,
    )
    .bind(user_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((Some(email), true)) = account else {
        return Ok(0);
    };
    let email = email.trim();
    if email.is_empty() {
        return Ok(0);
    }
    lock_defaults(&mut *conn, project_id, user_id).await?;

    let (had_it_before, has_ways) = match occasion {
        Occasion::Joined => (false, false),
        Occasion::AddressVerified | Occasion::LeftWithout => {
            kept_by_a_member(&mut *conn, project_id, user_id).await?
        }
    };
    let gets_address = match occasion {
        Occasion::Joined | Occasion::AddressVerified => true,
        Occasion::LeftWithout => !had_it_before && !has_ways,
    };
    if gets_address {
        write_ways(&mut *conn, project_id, user_id, email, had_it_before).await?;
    }
    if had_it_before {
        return Ok(0);
    }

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
    .execute(&mut *conn)
    .await?;

    let (events, pushed): (Vec<&str>, Vec<bool>) =
        DEFAULT_NOTIFICATION_SETTING_EVENTS.iter().copied().unzip();
    let written = sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" (
               "_id", "version", "projectId", "userId", "eventType",
               "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
               "alertByWhatsApp", "alertByTelegram", "alertByWebhook",
               "alertBySlack", "alertByMicrosoftTeams", "alertByMattermost",
               "alertByCustomChannel", "createdByActorType", "createdAt", "updatedAt"
           )
           SELECT gen_random_uuid(), 1, $1, $2, event."type",
                  TRUE, FALSE, FALSE, event."isPushed",
                  FALSE, FALSE, FALSE,
                  FALSE, FALSE, FALSE,
                  FALSE, 'System', NOW(), NOW()
           FROM unnest($3::text[], $4::boolean[]) AS event("type", "isPushed")
           WHERE NOT EXISTS (
               SELECT 1 FROM "UserNotificationSetting"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "eventType" = event."type" AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(events)
    .bind(pushed)
    .execute(conn)
    .await?;
    Ok(written.rows_affected())
}

/// Whether somebody was given what a member of the project starts with, and whether they have a way
/// to be paged there.
async fn kept_by_a_member(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<(bool, bool), sqlx::Error> {
    let has = |(table, counts): (&str, &str)| {
        format!(
            r#"EXISTS (SELECT 1 FROM "{table}" WHERE "projectId" = $1 AND "userId" = $2
                       AND "deletedAt" IS NULL AND {counts})"#
        )
    };
    let read = format!(
        "SELECT {}, {}",
        has((
            "UserNotificationSetting",
            r#""eventType" = ANY($3::text[])"#
        )),
        WAYS_TO_BE_PAGED.map(has).join(" OR ")
    );
    sqlx::query_as(sqlx::AssertSqlSafe(read))
        .bind(project_id)
        .bind(user_id)
        .bind(&SETTINGS_OF_WHO_IS_SET_UP[..])
        .fetch_one(conn)
        .await
}

/// Writes the ways a page reaches a member: the rules of `email`, for every severity and for their
/// shifts, and those of the custom channels that page everyone, as they were added to everybody
/// else's when they began to (Node's `addCustomChannelsPagingEveryoneForUser`). Whether a page
/// reaches one of these is asked as it is sent, so that a license renewed later finds the rules of
/// those who joined meanwhile. Who `had_it_before` gets the rules of an address that is new to
/// them, and no others.
async fn write_ways(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
    email: &str,
    had_it_before: bool,
) -> Result<(), sqlx::Error> {
    let (address, is_new) = verified_address(&mut *conn, project_id, user_id, email).await?;
    if had_it_before && !is_new {
        return Ok(());
    }
    let mut methods = vec![VerifiedNotificationMethod::Email(address)];
    if !had_it_before {
        // Nobody starts with a step that pages nowhere: who joins while a channel is off is noted,
        // and gets it once it is on again, from the job that adds channels to people's rules.
        let channels_on: Vec<Uuid> = sqlx::query_scalar(
            r#"WITH "channel" AS (
                   SELECT "_id", "isEnabled", "createdAt" FROM "CustomNotificationChannel"
                   WHERE "pageEveryoneByDefault" = TRUE AND "deletedAt" IS NULL
               ), "off" AS (
                   INSERT INTO "ou_joined_while_channel_off" ("channel_id", "project_id", "user_id")
                   SELECT "_id", $1, $2 FROM "channel" WHERE "isEnabled" = FALSE
                   ON CONFLICT DO NOTHING
               )
               SELECT "_id" FROM "channel" WHERE "isEnabled" = TRUE
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&mut *conn)
        .await?;
        methods.extend(
            channels_on
                .into_iter()
                .map(VerifiedNotificationMethod::CustomChannel),
        );
    }
    for method in methods {
        let steps = default_steps(
            &mut *conn,
            project_id,
            method.channel(),
            DefaultLadderSource::ReadFromProject,
        )
        .await?;
        insert_default_rules(&mut *conn, project_id, user_id, method, &steps).await?;
    }
    Ok(())
}

/// The `UserEmail` of somebody's own verified address in a project, and whether that is a new way
/// to reach them: the one that is there, which is verified with the account, or one made here.
async fn verified_address(
    conn: &mut PgConnection,
    project_id: Uuid,
    user_id: Uuid,
    email: &str,
) -> Result<(Uuid, bool), sqlx::Error> {
    let kept: Option<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "_id", "isVerified" FROM "UserEmail"
           WHERE "projectId" = $1 AND "userId" = $2 AND LOWER("email") = LOWER($3)
             AND "deletedAt" IS NULL
           ORDER BY "isVerified" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(email)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((address, is_verified)) = kept {
        if !is_verified {
            sqlx::query(
                r#"UPDATE "UserEmail"
                   SET "isVerified" = TRUE, "version" = "version" + 1, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(address)
            .execute(conn)
            .await?;
        }
        return Ok((address, !is_verified));
    }
    let address = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail"
           ("_id", "version", "projectId", "userId", "email",
            "isVerified", "verificationCode", "createdByActorType",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, TRUE, '', 'System', NOW(), NOW())"#,
    )
    .bind(address)
    .bind(project_id)
    .bind(user_id)
    .bind(email)
    .execute(conn)
    .await?;
    Ok((address, true))
}

/// [`write_defaults`] of somebody new in a transaction of its own.
pub async fn seed_default_notification_settings_for_user(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let mut write = pool.begin().await?;
    let written = write_defaults(&mut write, project_id, user_id, Occasion::Joined).await?;
    write.commit().await?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_starts_with_56_settings_of_which_12_also_push() {
        assert_eq!(DEFAULT_NOTIFICATION_SETTING_EVENTS.len(), 56);
        let push_count = DEFAULT_NOTIFICATION_SETTING_EVENTS
            .iter()
            .filter(|(_, push)| *push)
            .count();
        assert_eq!(push_count, 12);
        let unique: std::collections::HashSet<&str> = DEFAULT_NOTIFICATION_SETTING_EVENTS
            .iter()
            .map(|(ev, _)| *ev)
            .collect();
        assert_eq!(unique.len(), 56, "every default eventType must be unique");
        for event in SETTINGS_OF_WHO_IS_SET_UP {
            assert!(unique.contains(event), "{event}");
        }
    }
}
