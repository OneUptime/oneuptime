//! The owners told when OneUptime could not start again what it stopped, and when it runs again.
//!
//! Node said so only on the resource's and account's timelines and on the Savings page.
//! A machine left off is worse than one left on, and nobody reads a timeline at night, so
//! the resource's owners (the people named, and the accepted members of the teams named;
//! the project's owners when it has none) are also emailed: once for each stop, each email
//! kept in `OwnerNotificationDelivery`.

use super::cloud::CloudError;
use super::runner::ActionRow;
use super::starts::is_gone;
use chrono::{DateTime, Duration, Utc};
use ou_markdown::safe_html_escape;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::executors::owner_notifications::resolve_project_owner_user_ids;
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

/// `OwnerNotificationDelivery.kind` of the email that a start failed.
pub const START_FAILED_KIND: &str = "CloudSavingsStartFailed";
/// `OwnerNotificationDelivery.kind` of the email that the resource runs again.
pub const STARTED_AGAIN_KIND: &str = "CloudSavingsStartedAgain";
/// `OwnerNotificationDelivery.kind` of the email that a resize left a stopped machine off (`#21769`).
pub const RESIZE_LEFT_STOPPED_KIND: &str = "CloudSavingsResizeLeftStopped";
/// Each stop is told of once.
const ONLY_ONCE: i32 = 0;

/// The resource's owners, else the project's: `(user ids, whether they are the project's)`.
pub async fn owners_of(
    pool: &PgPool,
    project_id: Uuid,
    cloud_resource_id: Option<Uuid>,
) -> Result<(Vec<Uuid>, bool), sqlx::Error> {
    let mut owners: BTreeSet<Uuid> = BTreeSet::new();
    if let Some(resource_id) = cloud_resource_id {
        let users: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "CloudResourceOwnerUser"
               WHERE "projectId" = $1 AND "cloudResourceId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(resource_id)
        .fetch_all(pool)
        .await?;
        owners.extend(users);
        let members: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT tm."userId"
               FROM "CloudResourceOwnerTeam" ot
               INNER JOIN "TeamMember" tm ON tm."teamId" = ot."teamId"
               WHERE ot."projectId" = $1 AND ot."cloudResourceId" = $2
                 AND ot."deletedAt" IS NULL
                 AND tm."projectId" = $1 AND tm."hasAcceptedInvitation" = TRUE
                 AND tm."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(resource_id)
        .fetch_all(pool)
        .await?;
        owners.extend(members);
    }
    if !owners.is_empty() {
        return Ok((owners.into_iter().collect(), false));
    }
    Ok((
        resolve_project_owner_user_ids(pool, project_id).await?,
        true,
    ))
}

/// The day an email is kept for: days since 1970, for what is told once a day.
pub(crate) fn day_of(now: DateTime<Utc>) -> i32 {
    i32::try_from(now.timestamp().div_euclid(86_400)).unwrap_or(i32::MAX)
}

/// When OneUptime tries to start the stop again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    /// The schedule is on: every five minutes while its working hours run.
    WhileWorkingHoursRun,
    /// The schedule is switched off: the same.
    WhileSwitchedOff,
    /// The schedule was deleted: every five minutes.
    ScheduleDeleted,
    /// The resource is gone.
    Never,
}

impl Retry {
    /// What the email says of the resource, and of the tries to come.
    fn sentence(self) -> String {
        const STOPPED: &str =
            "It is still stopped. Start it in your cloud's console, or fix what is said above.";
        const TOLD_AGAIN: &str = "You hear from OneUptime when it runs again.";
        let tries = match self {
            Self::WhileWorkingHoursRun => {
                "OneUptime tries again every five minutes while the schedule's working hours run."
            }
            Self::WhileSwitchedOff => "The schedule is switched off: OneUptime tries again every five minutes while its working hours run.",
            Self::ScheduleDeleted => {
                "Its schedule was deleted: OneUptime tries again every five minutes."
            }
            Self::Never => {
                return "It is not in your cloud any more, so OneUptime does not try again.".to_string()
            }
        };
        format!("{STOPPED} {tries} {TOLD_AGAIN}")
    }
}

/// A resource as the emails name it.
fn name_of(action: &ActionRow) -> &str {
    action
        .resource_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&action.resource_id)
}

/// The email: what was not started, and why.
pub fn email_of(
    action: &ActionRow,
    schedule_name: Option<&str>,
    reason: &str,
    retry: Retry,
) -> (String, String) {
    let resource = name_of(action);
    let subject = format!("{resource} was not started again");
    let by = match schedule_name.filter(|name| !name.is_empty()) {
        Some(name) => format!(
            "the off-hours schedule <strong>{}</strong>",
            safe_html_escape(name)
        ),
        None => "an off-hours schedule".to_string(),
    };
    let body = format!(
        "<p>OneUptime stopped <strong>{}</strong> ({} {}) for {by}, and could not start it again:</p><p>{}</p><p>{}</p>",
        safe_html_escape(resource),
        safe_html_escape(&action.provider.to_uppercase()),
        safe_html_escape(&action.resource_id),
        safe_html_escape(reason),
        retry.sentence(),
    );
    (subject, body)
}

/// Emails the owners that a stop could not be started again: each owner once for each stop.
pub(super) async fn tell_owners_start_failed(
    pool: &PgPool,
    mail: &MailService,
    action: &ActionRow,
    error: &CloudError,
    now: DateTime<Utc>,
) -> Result<Emailed, sqlx::Error> {
    let schedule: Option<(String, bool, bool)> = match action.cloud_off_hours_schedule_id {
        Some(id) => {
            sqlx::query_as(
                r#"SELECT "name", "isEnabled", "deletedAt" IS NULL FROM "CloudOffHoursSchedule"
                   WHERE "_id" = $1"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await?
        }
        None => None,
    };
    let retry = match &schedule {
        _ if is_gone(error) => Retry::Never,
        Some((_, true, true)) => Retry::WhileWorkingHoursRun,
        Some((_, false, true)) => Retry::WhileSwitchedOff,
        _ => Retry::ScheduleDeleted,
    };
    let schedule_name = schedule
        .as_ref()
        .filter(|(_, _, kept)| *kept)
        .map(|(name, _, _)| name.as_str());
    let (owners, is_project_owner) =
        owners_of(pool, action.project_id, action.cloud_resource_id).await?;
    let (subject, body) = email_of(action, schedule_name, &error.message, retry);
    let email = OwnersEmail {
        project_id: action.project_id,
        kind: START_FAILED_KIND,
        resource_id: action.cloud_resource_id.unwrap_or(action.id),
        event_id: action.id,
        occurrence: ONLY_ONCE,
        is_project_owner,
        subject,
        body,
    };
    email_owners(pool, mail, &email, &owners, now).await
}

/// Emails those who heard that a stop could not be started again that it runs.
pub(super) async fn tell_owners_started_again(
    pool: &PgPool,
    mail: &MailService,
    action: &ActionRow,
    now: DateTime<Utc>,
) -> Result<Emailed, sqlx::Error> {
    let told: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT DISTINCT "userId", "isProjectOwner" FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2 AND "status" = 'Sent'"#,
    )
    .bind(START_FAILED_KIND)
    .bind(action.id)
    .fetch_all(pool)
    .await?;
    let resource = name_of(action);
    let email = OwnersEmail {
        project_id: action.project_id,
        kind: STARTED_AGAIN_KIND,
        resource_id: action.cloud_resource_id.unwrap_or(action.id),
        event_id: action.id,
        occurrence: ONLY_ONCE,
        is_project_owner: told.iter().any(|(_, is_project_owner)| *is_project_owner),
        subject: format!("{resource} runs again"),
        body: format!(
            "<p><strong>{}</strong> ({} {}), which OneUptime could not start again before, runs now.</p><p>{}</p>",
            safe_html_escape(resource),
            safe_html_escape(&action.provider.to_uppercase()),
            safe_html_escape(&action.resource_id),
            safe_html_escape(action.summary.as_deref().unwrap_or_default()),
        ),
    };
    let told: Vec<Uuid> = told.into_iter().map(|(user_id, _)| user_id).collect();
    email_owners(pool, mail, &email, &told, now).await
}

/// Emails the approver (and undo requester when undoing) plus the resource's owners when a
/// resize failed after stopping a running machine and could not start it again (`#21769`).
pub(super) async fn tell_owners_resize_left_stopped(
    pool: &PgPool,
    mail: &MailService,
    action: &ActionRow,
    is_undo: bool,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<Emailed, sqlx::Error> {
    let (owners, is_project_owner) =
        owners_of(pool, action.project_id, action.cloud_resource_id).await?;
    let mut recipients: BTreeSet<Uuid> = owners.into_iter().collect();
    for user_id in [
        action.approved_by_user_id,
        action.first_approved_by_user_id,
        action.requested_by_user_id,
        is_undo.then_some(action.undone_by_user_id).flatten(),
    ]
    .into_iter()
    .flatten()
    {
        recipients.insert(user_id);
    }
    let recipients: Vec<Uuid> = recipients.into_iter().collect();
    let resource = name_of(action);
    let what = if is_undo {
        "undoing a resize"
    } else {
        "a resize"
    };
    let email = OwnersEmail {
        project_id: action.project_id,
        kind: RESIZE_LEFT_STOPPED_KIND,
        resource_id: action.cloud_resource_id.unwrap_or(action.id),
        event_id: action.id,
        occurrence: if is_undo { 1 } else { 0 },
        is_project_owner,
        subject: format!("{resource} is still stopped after {what} failed"),
        body: format!(
            "<p>OneUptime stopped <strong>{}</strong> ({} {}) for {what}, and could not finish or start it again:</p><p>{}</p><p>It is still stopped. Start it in your cloud's console.</p>",
            safe_html_escape(resource),
            safe_html_escape(&action.provider.to_uppercase()),
            safe_html_escape(&action.resource_id),
            safe_html_escape(reason),
        ),
    };
    email_owners(pool, mail, &email, &recipients, now).await
}

/// An email to the owners of a record, which each of them gets once.
#[derive(Debug, Clone)]
pub(crate) struct OwnersEmail {
    pub(crate) project_id: Uuid,
    /// `OwnerNotificationDelivery.kind`.
    pub(crate) kind: &'static str,
    /// The record it is about.
    pub(crate) resource_id: Uuid,
    /// What happened to it, and which time: nobody is emailed twice about the same.
    pub(crate) event_id: Uuid,
    pub(crate) occurrence: i32,
    /// Whether the project's owners are told, as the record has none of its own.
    pub(crate) is_project_owner: bool,
    pub(crate) subject: String,
    /// HTML.
    pub(crate) body: String,
}

/// What became of an email to the owners of a record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Emailed {
    /// Those it was sent to now.
    pub(crate) sent: u64,
    /// Those it could not be sent to yet.
    pub(crate) failed: u64,
}

/// When an email that failed `attempts` times is tried again: after five minutes, then after
/// twice as long each time, and once a day in the end.
fn next_attempt(attempts: i32, attempted_at: DateTime<Utc>) -> DateTime<Utc> {
    let doublings = u32::try_from(attempts.saturating_sub(1))
        .unwrap_or(0)
        .min(9);
    attempted_at + Duration::minutes(5 * 2i64.pow(doublings)).min(Duration::days(1))
}

/// Emails those of `owners` who were not emailed about it yet, and keeps whom it told. Called
/// again, it tries once more what could not be sent.
pub(crate) async fn email_owners(
    pool: &PgPool,
    mail: &MailService,
    email: &OwnersEmail,
    owners: &[Uuid],
    now: DateTime<Utc>,
) -> Result<Emailed, sqlx::Error> {
    let mut emailed = Emailed::default();
    for user_id in owners {
        let before: Option<(String, i32, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "status", "attempts", "attemptedAt" FROM "OwnerNotificationDelivery"
               WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "userId" = $4"#,
        )
        .bind(email.kind)
        .bind(email.event_id)
        .bind(email.occurrence)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
        if let Some((status, attempts, attempted_at)) = before {
            if status != "Failed" {
                continue;
            }
            if now < next_attempt(attempts, attempted_at) {
                emailed.failed += 1;
                continue;
            }
        }
        let address: Option<String> = sqlx::query_scalar(
            r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(user_id)
        .fetch_optional(pool)
        .await?
        .flatten();
        let status = match address.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
            Some(address) => {
                let message = OutgoingEmail {
                    to_email: address.to_string(),
                    envelope: EmailEnvelope {
                        subject: email.subject.clone(),
                        is_subject_literal: true,
                        body: Some(email.body.clone()),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let options = EmailSendOptions {
                    project_id: Some(email.project_id.to_string()),
                    ..Default::default()
                };
                match mail.send(&message, &options).await {
                    Ok(()) => {
                        emailed.sent += 1;
                        "Sent"
                    }
                    Err(error) => {
                        emailed.failed += 1;
                        tracing::warn!(
                            "{}: could not email owner {user_id} about {}: {error}",
                            email.kind,
                            email.resource_id
                        );
                        "Failed"
                    }
                }
            }
            None => "Skipped",
        };
        sqlx::query(
            r#"INSERT INTO "OwnerNotificationDelivery"
               ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence",
                "userId", "isProjectOwner", "status", "attempts", "attemptedAt",
                "createdAt", "updatedAt", "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, $10, $10, 'System')
               ON CONFLICT ("kind", "eventId", "occurrence", "userId") DO UPDATE
               SET "status" = EXCLUDED."status",
                   "attempts" = "OwnerNotificationDelivery"."attempts" + 1,
                   "attemptedAt" = EXCLUDED."attemptedAt", "updatedAt" = EXCLUDED."updatedAt",
                   "version" = "OwnerNotificationDelivery"."version" + 1"#,
        )
        .bind(Uuid::new_v4())
        .bind(email.project_id)
        .bind(email.kind)
        .bind(email.resource_id)
        .bind(email.event_id)
        .bind(email.occurrence)
        .bind(user_id)
        .bind(email.is_project_owner)
        .bind(status)
        .bind(now)
        .execute(pool)
        .await?;
    }
    Ok(emailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_count_from_1970() {
        let day = DateTime::parse_from_rfc3339("1970-01-02T05:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_default();
        assert_eq!(day_of(day), 1);
    }

    #[test]
    fn an_email_that_fails_is_tried_less_and_less_often() {
        let at = DateTime::<Utc>::default();
        let waits: Vec<i64> = [1, 2, 3, 4, 9, 10, 1_000]
            .map(|attempts| (next_attempt(attempts, at) - at).num_minutes())
            .to_vec();
        assert_eq!(waits, [5, 10, 20, 40, 1_280, 1_440, 1_440]);
    }
}
