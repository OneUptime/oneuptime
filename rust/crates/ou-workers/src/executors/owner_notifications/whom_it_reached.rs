//! Whom a notification of a record's owners reached, and why it did not reach the others, for the
//! item that the record's feed keeps of it.

use crate::executors::support::ExecutorDeps;
use crate::owner_dispatch::OwnerNotificationKind;
use crate::owner_words::{feed_person_name, feed_whom_it_reached, NotReached};
use chrono::{DateTime, Duration, Utc};
use ou_auth::default_notification_settings::DEFAULT_NOTIFICATION_SETTING_EVENTS;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{user_markdown, FEED_NOBODY_NAMED};
use ou_model_hooks::DashboardUrl;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How long telling an owner may take. A mail server that does not answer is asked three times,
/// for a minute each, and whoever still says "Sending" after this was left by a server that
/// stopped.
const TOLD_WITHIN_MINUTES: i64 = 10;

/// One owner of a notification, as its row says.
#[derive(Debug, Clone)]
pub struct OwnerRow {
    /// The owner.
    pub user_id: Uuid,
    /// Whether they are told as one of the project's owners, in place of a record with none.
    pub is_project_owner: bool,
    status: String,
    feed_status: Option<String>,
    attempted_at: Option<DateTime<Utc>>,
}

impl OwnerRow {
    /// Whether they are still to be told: nobody set out to, or every attempt so far failed.
    pub fn is_to_tell(&self) -> bool {
        self.status == "Pending"
    }

    /// Whether nobody set out to tell them since `moment`.
    pub fn is_left_alone_since(&self, moment: DateTime<Utc>) -> bool {
        self.attempted_at.is_none_or(|at| at <= moment)
    }

    /// Whether somebody set out to tell them, and nothing came of it yet.
    pub fn is_unanswered(&self) -> bool {
        self.status == "Sending"
    }

    /// Whether they are still to be told, by a later run or by the one that tells them at `now`.
    pub fn is_still_told(&self, now: DateTime<Utc>) -> bool {
        let given_up_since = now - Duration::minutes(TOLD_WITHIN_MINUTES);
        self.is_to_tell()
            || self.is_unanswered() && self.attempted_at.is_some_and(|at| at > given_up_since)
    }

    /// Whether the notification's feed item is still to be written, as far as they go.
    pub fn is_feed_pending(&self) -> bool {
        self.feed_status.as_deref() == Some("Pending")
    }

    /// Whether a message went to them, and no feed item names them yet.
    pub fn is_told_unsaid(&self) -> bool {
        self.status == "Sent" && self.is_feed_pending()
    }

    /// Whether no message went to them, and none will.
    pub fn was_sent_nothing(&self) -> bool {
        self.status == "Failed" || self.had_no_method()
    }

    /// Whether there was no method to tell them by.
    fn had_no_method(&self) -> bool {
        self.status == "Sent" && self.feed_status.as_deref() == Some("NotWritten")
    }
}

/// The owners of the notification of `kind` about `event_id`, in the order they were written down.
///
/// # Errors
///
/// When the database does not answer.
pub async fn rows_of(
    pool: &PgPool,
    kind: OwnerNotificationKind,
    project_id: Uuid,
    event_id: Uuid,
    occurrence: i32,
) -> Result<Vec<OwnerRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "userId", "isProjectOwner", "status", "feedStatus", "attemptedAt"
           FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3 AND "projectId" = $4
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(kind.as_str())
    .bind(event_id)
    .bind(occurrence)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut owners = Vec::with_capacity(rows.len());
    for row in rows {
        owners.push(OwnerRow {
            user_id: row.try_get("userId")?,
            is_project_owner: row
                .try_get::<Option<bool>, _>("isProjectOwner")?
                .unwrap_or(false),
            status: row
                .try_get::<Option<String>, _>("status")?
                .unwrap_or_default(),
            feed_status: row.try_get("feedStatus")?,
            attempted_at: row.try_get("attemptedAt")?,
        });
    }
    Ok(owners)
}

/// Those of `rows` whom no message has reached for certain, and why: by their settings for
/// `event_type` as they are now, moments after they were to be told. Nobody when their settings
/// cannot be read, so that a feed says nothing untrue.
pub async fn not_reached(
    pool: &PgPool,
    project_id: Uuid,
    event_type: &str,
    rows: &[OwnerRow],
) -> Vec<(Uuid, NotReached)> {
    let without_a_method: Vec<Uuid> = rows
        .iter()
        .filter(|row| row.had_no_method())
        .map(|row| row.user_id)
        .collect();
    let have_it_on = match who_have_it_on(pool, project_id, event_type, &without_a_method).await {
        Ok(users) => users,
        Err(error) => {
            tracing::error!(
                project_id = %project_id,
                error = %error,
                "why owners were not told could not be read; the feed does not say"
            );
            return Vec::new();
        }
    };
    let why = |row: &OwnerRow| match row.status.as_str() {
        "Failed" => Some(NotReached::Failed),
        "Pending" => Some(NotReached::TriedAgain),
        "Sending" => Some(NotReached::NotKnown),
        _ if !row.had_no_method() => None,
        _ if have_it_on.contains(&row.user_id) => Some(NotReached::NothingSetUp),
        _ => Some(NotReached::TurnedOff),
    };
    rows.iter()
        .filter_map(|row| Some((row.user_id, why(row)?)))
        .collect()
}

/// Which of `users` have any channel on for `event_type` in the project.
async fn who_have_it_on(
    pool: &PgPool,
    project_id: Uuid,
    event_type: &str,
    users: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    if users.is_empty() {
        return Ok(HashSet::new());
    }
    let users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "eventType" = $2 AND "userId" = ANY($3)
             AND "deletedAt" IS NULL
             AND ("alertByEmail" OR "alertBySMS" OR "alertByCall" OR "alertByPush"
                  OR "alertByWhatsApp" OR "alertByTelegram" OR "alertByWebhook"
                  OR "alertBySlack" OR "alertByMicrosoftTeams" OR "alertByMattermost"
                  OR "alertByCustomChannel")"#,
    )
    .bind(project_id)
    .bind(event_type)
    .bind(users)
    .fetch_all(pool)
    .await?;
    Ok(users.into_iter().collect())
}

/// Whether owners are told of `event_type` until they turn it off, rather than once they turn it
/// on, as with a note.
pub fn is_on_by_default(event_type: &str) -> bool {
    DEFAULT_NOTIFICATION_SETTING_EVENTS
        .iter()
        .any(|(on_by_default, _)| *on_by_default == event_type)
}

/// What a notification's feed item says beside: whom it reached, as `named`, and by name those
/// left out as the record's on-call page reached them, and those it did not reach. None when
/// there is nobody to name.
pub async fn details(
    pool: &PgPool,
    named: &[MarkdownText],
    by_page: &[Uuid],
    not_reached: &[(Uuid, NotReached)],
) -> Option<String> {
    let mut others: Vec<Uuid> = by_page.to_vec();
    others.extend(not_reached.iter().map(|(user_id, _)| *user_id));
    let names = Names::read(pool, &others).await;
    let by_page: Vec<MarkdownText> = by_page.iter().map(|user_id| names.of(*user_id)).collect();
    let not_reached: Vec<(NotReached, MarkdownText)> = not_reached
        .iter()
        .map(|(user_id, why)| (*why, names.of(*user_id)))
        .collect();
    Some(feed_whom_it_reached(named, by_page, &not_reached)).filter(|said| !said.is_empty())
}

/// Each of `users` as `UserService.getUserMarkdownString` writes them: by name, linked to their
/// page in the project.
pub async fn linked(deps: &ExecutorDeps, project_id: Uuid, users: &[Uuid]) -> Vec<MarkdownText> {
    let dashboard = DashboardUrl::from_env(&deps.env);
    let project = project_id.to_string();
    let mut people = Vec::with_capacity(users.len());
    for user_id in users {
        let user_id = user_id.to_string();
        people.push(
            user_markdown(&deps.service, &dashboard, &user_id, Some(&project))
                .await
                .unwrap_or_else(|_| {
                    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(FEED_NOBODY_NAMED)])
                }),
        );
    }
    people
}

/// What a feed calls people who are not linked (`OwnerNotificationFeedText.personName`).
#[derive(Debug, Default)]
pub struct Names(HashMap<Uuid, (Option<String>, Option<String>)>);

impl Names {
    /// Reads the names and addresses of `users`.
    pub async fn read(pool: &PgPool, users: &[Uuid]) -> Self {
        if users.is_empty() {
            return Self::default();
        }
        let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "name"::text, "email"::text FROM "User" WHERE "_id" = ANY($1)"#,
        )
        .bind(users)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        Self(
            rows.into_iter()
                .map(|(id, name, email)| (id, (name, email)))
                .collect(),
        )
    }

    /// What `user_id` is called.
    pub fn of(&self, user_id: Uuid) -> MarkdownText {
        let (name, email) = self.0.get(&user_id).cloned().unwrap_or_default();
        feed_person_name(name.as_deref(), email.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user_notifications as settings;

    #[test]
    fn owners_are_told_of_what_happens_to_a_record_until_they_turn_it_off() {
        for on in [
            settings::EVENT_INCIDENT_CREATED_OWNER,
            settings::EVENT_INCIDENT_STATE_CHANGED,
            settings::EVENT_INCIDENT_REMINDER,
            settings::EVENT_ALERT_CREATED_OWNER,
            settings::EVENT_ALERT_STATE_CHANGED,
            settings::EVENT_ALERT_REMINDER,
            settings::EVENT_INCIDENT_EPISODE_CREATED,
            settings::EVENT_INCIDENT_EPISODE_STATE_CHANGED,
            settings::EVENT_ALERT_EPISODE_CREATED,
            settings::EVENT_ALERT_EPISODE_STATE_CHANGED,
            settings::EVENT_SCHEDULED_MAINTENANCE_REMINDER,
        ] {
            assert!(is_on_by_default(on), "{on}");
        }
        for off in [
            settings::EVENT_INCIDENT_NOTE_POSTED,
            settings::EVENT_ALERT_NOTE_POSTED,
            settings::EVENT_SCHEDULED_MAINTENANCE_CREATED,
            settings::EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
            settings::EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED,
        ] {
            assert!(!is_on_by_default(off), "{off}");
        }
    }

    #[test]
    fn an_owner_being_told_is_given_up_on_after_ten_minutes() {
        let now = Utc::now();
        let row = |status: &str, feed_status: &str, minutes: i64| OwnerRow {
            user_id: Uuid::nil(),
            is_project_owner: false,
            status: status.to_string(),
            feed_status: Some(feed_status.to_string()),
            attempted_at: Some(now - Duration::minutes(minutes)),
        };
        assert!(row("Pending", "Pending", 60).is_still_told(now));
        assert!(row("Sending", "Pending", 9).is_still_told(now));
        assert!(!row("Sending", "Pending", 10).is_still_told(now));
        assert!(!row("Sent", "Pending", 0).is_still_told(now));

        // What each says of them once they are not: only the feed's own column tells one a message
        // went to from one with no method to tell them by.
        for (status, feed_status, told_unsaid, sent_nothing) in [
            ("Sent", "Pending", true, false),
            ("Sent", "Written", false, false),
            ("Sent", "NotWritten", false, true),
            ("Failed", "NotWritten", false, true),
            ("Sending", "Pending", false, false),
        ] {
            let row = row(status, feed_status, 60);
            assert_eq!(row.is_told_unsaid(), told_unsaid, "{status}, {feed_status}");
            assert_eq!(
                row.was_sent_nothing(),
                sent_nothing,
                "{status}, {feed_status}"
            );
        }
    }
}
