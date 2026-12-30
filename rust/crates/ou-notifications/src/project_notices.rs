//! What people of a project are owed about what the project sends with: that a connection to Slack,
//! Microsoft Teams, Mattermost or Matrix takes no more posts, that a phone account or a mail
//! server of the project's own fails, and that Auto Recharge could not charge the project for SMS
//! and calls. Each is written down with what happened ([`ou_db_pg::owed_notices`]). A job of the
//! workers (`ou_workers::executors::project_notices`) tells them, as it stands by then, and nobody
//! once it is over.

use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::decode_character_references;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::email_templates::SafeHtml;
use crate::project_messaging::project_name;
use crate::project_sending::{ProjectMessage, SenderRow};
use crate::sms_or_call_auto_recharge::{
    note_owners_told, read_auto_recharge, SmsOrCallAutoRecharge,
};
use crate::workspace_broken_state::broken_email;

/// The job that tells the owners and admins of a project of a [`BrokenConnectionNotice`].
pub const BROKEN_CONNECTION_NOTICE_JOB_NAME: &str = "WorkspaceConnection:TellOwnersItTakesNoPosts";

/// The job that tells the owners of a project of a [`FailingSenderNotice`].
pub const FAILING_SENDER_NOTICE_JOB_NAME: &str = "ProjectSender:TellOwnersItFails";

/// The job that tells the owners of a project of a [`RechargeFailedNotice`].
pub const RECHARGE_FAILED_NOTICE_JOB_NAME: &str = "SmsAndCallBalance:TellOwnersARechargeFailed";

/// The Dashboard's address, which an email links to: none on a server without a `HOST`.
pub fn dashboard_url(env: &EnvSource) -> Option<String> {
    let host = env.get("HOST")?.trim().trim_end_matches('/');
    let protocol = env.http_protocol();
    (!host.is_empty()).then(|| format!("{protocol}://{host}/dashboard"))
}

/// An email to people of a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectEmail {
    /// The project.
    pub project_id: Uuid,
    /// The email's subject, as it stands.
    pub subject: String,
    /// What it says, as HTML.
    pub html: SafeHtml,
}

/// The project's name, as an email to its people has it.
async fn name_of(pool: &PgPool, project_id: Uuid) -> Result<String, sqlx::Error> {
    let name = project_name(pool, project_id).await?;
    let name = name.filter(|name| !name.is_empty());
    Ok(name.unwrap_or_else(|| "your project".to_string()))
}

/// A project's connection to a workspace that takes no more posts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrokenConnectionNotice {
    /// The connection.
    pub connection_id: Uuid,
}

impl BrokenConnectionNotice {
    /// What is owed for a connection marked at `since`. While one of it waits, another is not
    /// written down.
    pub(crate) fn owed_since(self, since: DateTime<Utc>) -> OwedNotice {
        let key = format!("connection-broken:{}", self.connection_id);
        let name = format!("{key}:{}", since.timestamp_millis());
        OwedNotice::new(BROKEN_CONNECTION_NOTICE_JOB_NAME, name, json!(self)).unless_owed(key)
    }

    /// The email about it. None for a connection that takes posts again, or is gone.
    pub async fn email(
        self,
        pool: &PgPool,
        dashboard_url: Option<&str>,
    ) -> Result<Option<ProjectEmail>, sqlx::Error> {
        let broken: Option<(Uuid, String, DateTime<Utc>, String)> = sqlx::query_as(
            r#"SELECT connection."projectId", connection."workspaceType",
                      connection."brokenSince", COALESCE(connection."brokenReason", '')
               FROM "WorkspaceProjectAuthToken" connection
               INNER JOIN "Project" project
                 ON project."_id" = connection."projectId" AND project."deletedAt" IS NULL
               WHERE connection."_id" = $1 AND connection."deletedAt" IS NULL
                 AND connection."brokenSince" IS NOT NULL"#,
        )
        .bind(self.connection_id)
        .fetch_optional(pool)
        .await?;
        let Some((project_id, workspace, since, reason)) = broken else {
            return Ok(None);
        };
        let Some(workspace) = WorkspaceType::from_value(&workspace) else {
            return Ok(None);
        };
        let project = name_of(pool, project_id).await?;
        let (subject, html) = broken_email(
            dashboard_url,
            project_id,
            &project,
            workspace,
            since,
            &reason,
        );
        Ok(Some(ProjectEmail {
            project_id,
            subject,
            html,
        }))
    }
}

/// A sender of a project's own that fails: its account with a phone provider, or its mail server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailingSenderNotice {
    /// Its configuration.
    pub sender_id: Uuid,
    /// Whether it is a mail server.
    pub is_mail_server: bool,
}

impl FailingSenderNotice {
    /// The table its configuration is in.
    pub(crate) const fn table(self) -> &'static str {
        if self.is_mail_server {
            ProjectMessage::Email.table()
        } else {
            ProjectMessage::Sms.table()
        }
    }

    /// What is owed for a sender that fails `since` then. While one of it waits, another is not
    /// written down.
    pub(crate) fn owed_since(self, since: DateTime<Utc>) -> OwedNotice {
        let key = format!("sender-fails:{}", self.sender_id);
        let name = format!("{key}:{}", since.timestamp_millis());
        OwedNotice::new(FAILING_SENDER_NOTICE_JOB_NAME, name, json!(self)).unless_owed(key)
    }

    /// The email about it. None for a sender that sends again, or is gone.
    pub async fn email(
        self,
        pool: &PgPool,
        dashboard_url: Option<&str>,
    ) -> Result<Option<ProjectEmail>, sqlx::Error> {
        let mut connection = pool.acquire().await?;
        let sender = SenderRow::lock(&mut connection, self).await?;
        drop(connection);
        let Some(notice) = sender.and_then(SenderRow::failing_notice) else {
            return Ok(None);
        };
        let project = name_of(pool, notice.project_id).await?;
        let (subject, html) = notice.email(&project, dashboard_url);
        Ok(Some(ProjectEmail {
            project_id: notice.project_id,
            subject,
            html,
        }))
    }

    /// Notes that the owners were told: they are not again for as long as the sender fails.
    pub async fn note_told(self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let mut transaction = pool.begin().await?;
        let sender = SenderRow::lock(&mut transaction, self).await?;
        // One that sends again meanwhile is told of anew when it fails the next time.
        if sender.and_then(SenderRow::failing_notice).is_some() {
            let table = self.table();
            let note = format!(
                r#"UPDATE "{table}" SET "failingNoticeSentToOwners" = TRUE WHERE "_id" = $1"#
            );
            let note = sqlx::query(AssertSqlSafe(note)).bind(self.sender_id);
            note.execute(&mut *transaction).await?;
        }
        transaction.commit().await
    }
}

/// Auto Recharge of a project's SMS and call balance that could not charge the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RechargeFailedNotice {
    /// The project.
    pub project_id: Uuid,
    /// What the email says, as HTML: what to put right, by why the charge failed.
    pub html: String,
}

impl RechargeFailedNotice {
    /// What is owed for a charge that failed now. While one of the project waits, another is not
    /// written down.
    pub(crate) fn owed_now(&self) -> OwedNotice {
        let key = format!("sms-and-call-recharge-failed:{}", self.project_id);
        let name = format!("{key}:{}", Utc::now().timestamp_millis());
        OwedNotice::new(RECHARGE_FAILED_NOTICE_JOB_NAME, name, json!(self)).unless_owed(key)
    }

    /// The email about it. None once the balance needs no recharge, or the project is gone.
    pub async fn email(&self, pool: &PgPool) -> Result<Option<ProjectEmail>, sqlx::Error> {
        let balance = read_auto_recharge(pool, self.project_id).await?;
        if !balance.is_some_and(|balance| balance.is_low()) {
            return Ok(None);
        }
        let project = project_name(pool, self.project_id).await?;
        Ok(Some(ProjectEmail {
            project_id: self.project_id,
            subject: format!(
                "ACTION REQUIRED: SMS and Call Recharge Failed for project - {}",
                project.unwrap_or_default()
            ),
            html: SafeHtml::new().text(&decode_character_references(&self.html)),
        }))
    }

    /// What one notice claims for a day: the owners hear of failed charges once a day at most.
    pub fn daily_claim(&self) -> String {
        SmsOrCallAutoRecharge::owner_notice_key(self.project_id)
    }

    /// Notes on the project that its owners were told.
    pub async fn note_told(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        note_owners_told(pool, self.project_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dashboard_is_where_the_server_says_it_is() {
        let settings = |host: Option<&'static str>, protocol: Option<&'static str>| {
            let set = [("HOST", host), ("HTTP_PROTOCOL", protocol)];
            let set = set
                .into_iter()
                .filter_map(|(name, value)| Some((name, value?)));
            dashboard_url(&EnvSource::from_pairs(set))
        };
        assert_eq!(
            settings(Some("ou.test"), Some("https")).as_deref(),
            Some("https://ou.test/dashboard")
        );
        assert_eq!(
            settings(Some("ou.test/"), Some("HTTPS")).as_deref(),
            Some("http://ou.test/dashboard")
        );
        assert_eq!(settings(None, Some("https")), None);
    }
}
