//! The owners told when OneUptime could not start again what it stopped.
//!
//! Node said so only on the resource's and account's timelines and on the Savings page.
//! A machine left off is worse than one left on, and nobody reads a timeline at night, so
//! the resource's owners (the people named, and the accepted members of the teams named;
//! the project's owners when it has none) are also emailed: once a day for each change at
//! most, each email kept in `OwnerNotificationDelivery`.

use super::runner::ActionRow;
use chrono::{DateTime, Utc};
use ou_markdown::safe_html_escape;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::executors::owner_notifications::resolve_project_owner_user_ids;
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

/// `OwnerNotificationDelivery.kind` of these emails.
pub const DELIVERY_KIND: &str = "CloudSavingsStartFailed";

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

/// The day an email is kept for: days since 1970, so each change is told once a day.
pub(crate) fn day_of(now: DateTime<Utc>) -> i32 {
    i32::try_from(now.timestamp().div_euclid(86_400)).unwrap_or(i32::MAX)
}

/// When OneUptime tries to start the stop again: its schedule's next working hours, or
/// every run when no enabled schedule will (`startLeftStops`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    /// The schedule is on: when its working hours next begin.
    NextWorkingHours,
    /// The schedule is switched off: every five minutes while its working hours run.
    WhileSwitchedOff,
    /// The schedule was deleted: every five minutes.
    ScheduleDeleted,
}

impl Retry {
    fn sentence(self) -> &'static str {
        match self {
            Self::NextWorkingHours => {
                "OneUptime tries again when the schedule's working hours next begin."
            }
            Self::WhileSwitchedOff => "The schedule is switched off: OneUptime tries again every five minutes while its working hours run.",
            Self::ScheduleDeleted => {
                "Its schedule was deleted: OneUptime tries again every five minutes."
            }
        }
    }
}

/// The email: what was not started, and why.
pub fn email_of(
    action: &ActionRow,
    schedule_name: Option<&str>,
    reason: &str,
    retry: Retry,
) -> (String, String) {
    let resource = action
        .resource_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&action.resource_id)
        .to_string();
    let subject = format!("{resource} was not started again");
    let by = match schedule_name.filter(|name| !name.is_empty()) {
        Some(name) => format!(
            "the off-hours schedule <strong>{}</strong>",
            safe_html_escape(name)
        ),
        None => "an off-hours schedule".to_string(),
    };
    let body = format!(
        "<p>OneUptime stopped <strong>{}</strong> ({} {}) for {by}, and could not start it again:</p><p>{}</p><p>It is still stopped. Start it in your cloud's console, or fix what is said above. {} The resource's timeline and Cloud &gt; Savings show each try.</p>",
        safe_html_escape(&resource),
        safe_html_escape(&action.provider.to_uppercase()),
        safe_html_escape(&action.resource_id),
        safe_html_escape(reason),
        retry.sentence(),
    );
    (subject, body)
}

/// Emails the owners that a stop could not be started again: each owner once a day for
/// each change. Returns how many were emailed.
pub async fn tell_owners_start_failed(
    pool: &PgPool,
    mail: &MailService,
    action: &ActionRow,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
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
        Some((_, true, true)) => Retry::NextWorkingHours,
        Some((_, false, true)) => Retry::WhileSwitchedOff,
        _ => Retry::ScheduleDeleted,
    };
    let schedule_name = schedule
        .as_ref()
        .filter(|(_, _, kept)| *kept)
        .map(|(name, _, _)| name.as_str());
    let (owners, is_project_owner) =
        owners_of(pool, action.project_id, action.cloud_resource_id).await?;
    let (subject, body) = email_of(action, schedule_name, reason, retry);
    let email = OwnersEmail {
        project_id: action.project_id,
        kind: DELIVERY_KIND,
        resource_id: action.cloud_resource_id.unwrap_or(action.id),
        event_id: action.id,
        occurrence: day_of(now),
        is_project_owner,
        subject,
        body,
    };
    email_owners(pool, mail, &email, &owners, now).await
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

/// Emails those of `owners` who were not emailed about it yet, and keeps whom it told. Returns
/// how many were emailed.
pub(crate) async fn email_owners(
    pool: &PgPool,
    mail: &MailService,
    email: &OwnersEmail,
    owners: &[Uuid],
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let mut told = 0u64;
    for user_id in owners {
        let already: Option<i32> = sqlx::query_scalar(
            r#"SELECT 1 FROM "OwnerNotificationDelivery"
               WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "userId" = $4"#,
        )
        .bind(email.kind)
        .bind(email.event_id)
        .bind(email.occurrence)
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
        if already.is_some() {
            continue;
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
                        told += 1;
                        "Sent"
                    }
                    Err(error) => {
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
                "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, $10, $10)
               ON CONFLICT DO NOTHING"#,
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
    Ok(told)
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
}
