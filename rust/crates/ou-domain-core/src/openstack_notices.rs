//! WHO AN OPENSTACK PROJECT NOTICE TELLS (Node's `Types/OpenStack/OpenStackProjectNotice`).
//!
//! A notice tells one email, one webhook or one status page, and only once an operator has seen
//! who it tells: turning it on records the recipient its preview showed (`previewedRecipient`),
//! and a notice whose address has changed since tells nobody.
//!
//! A webhook's address is its credential, so `webhookUrl` is kept encrypted at rest, and so is
//! `previewedRecipient`, which holds a copy of it ("webhook:<address>"). Every reader of either
//! comes through here, which reads them whether they are encrypted yet or not.

use chrono::{DateTime, Utc};
use ou_db_pg::extract_uuid;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use uuid::Uuid;

/// Reads a value its column keeps encrypted at rest; `None` when it cannot be read.
pub type ReadStored<'a> = &'a dyn Fn(&str) -> Option<String>;

/// How a notice tells its recipient (`OpenStackProjectNoticeChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeChannel {
    /// An email.
    Email,
    /// A post to a webhook.
    Webhook,
    /// A private status page an operator made for the project, which tells whoever may read it.
    StatusPage,
}

impl NoticeChannel {
    /// Its name, as the Dashboard reads it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Email => "Email",
            Self::Webhook => "Webhook",
            Self::StatusPage => "Status Page",
        }
    }
}

/// The one address a notice holds, its webhook's read.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct NoticeAddress {
    /// An email address.
    pub email: Option<String>,
    /// A webhook's address.
    pub webhook_url: Option<String>,
    /// A status page of the project.
    pub status_page_id: Option<Uuid>,
}

/// Never the webhook's address: it is its credential.
impl std::fmt::Debug for NoticeAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoticeAddress")
            .field("channel", &self.channel())
            .finish_non_exhaustive()
    }
}

impl NoticeAddress {
    /// A notice's address, from a row with its `email`, `webhookUrl` and `statusPageId`.
    ///
    /// # Errors
    ///
    /// When the row holds no such columns.
    pub fn of_row(row: &PgRow, read: ReadStored<'_>) -> Result<Self, sqlx::Error> {
        let text = |value: Option<String>| {
            value
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        let stored_url: Option<String> = row.try_get("webhookUrl")?;
        Ok(Self {
            email: text(row.try_get("email")?),
            webhook_url: text(stored_url.and_then(|stored| read(&stored))),
            status_page_id: row.try_get("statusPageId")?,
        })
    }

    /// The address a record of the ORM holds - one it read, its webhook's decrypted already, or
    /// one about to be created.
    pub fn of_record(record: &Map<String, Value>) -> Self {
        let text = |column: &str| {
            record
                .get(column)
                .and_then(Value::as_str)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        Self {
            email: text("email"),
            webhook_url: text("webhookUrl"),
            status_page_id: record
                .get("statusPageId")
                .and_then(|id| extract_uuid(id).ok()),
        }
    }

    /// Whichever one it holds, and none when it holds anything else: a notice tells exactly one
    /// (`getOpenStackNoticeChannel`).
    pub fn channel(&self) -> Option<NoticeChannel> {
        match (&self.email, &self.webhook_url, &self.status_page_id) {
            (Some(_), None, None) => Some(NoticeChannel::Email),
            (None, Some(_), None) => Some(NoticeChannel::Webhook),
            (None, None, Some(_)) => Some(NoticeChannel::StatusPage),
            _ => None,
        }
    }

    /// The address as an operator reads it: a status page has none.
    pub fn address(&self) -> &str {
        self.email
            .as_deref()
            .or(self.webhook_url.as_deref())
            .unwrap_or_default()
    }

    /// The one string that says who a notice tells: what a preview is of, and what two notices
    /// are the same recipient by (`getOpenStackNoticeRecipient`). An email's case means nothing
    /// to anyone's mail server, and an address's does.
    pub fn recipient(&self) -> Option<String> {
        Some(match self.channel()? {
            NoticeChannel::Email => format!("email:{}", self.address().to_lowercase()),
            NoticeChannel::Webhook => format!("webhook:{}", self.address()),
            NoticeChannel::StatusPage => format!("statusPage:{}", self.status_page_id?),
        })
    }
}

/// Whether a notice is on, and for the recipient an operator saw
/// (`isOpenStackProjectNoticeArmed`): from a row with its address's columns, `isEnabled`,
/// `previewSeenAt` and `previewedRecipient`.
///
/// # Errors
///
/// When the row holds no such columns.
pub fn is_notice_armed(row: &PgRow, read: ReadStored<'_>) -> Result<bool, sqlx::Error> {
    let is_enabled: bool = row.try_get("isEnabled")?;
    let preview_seen_at: Option<DateTime<Utc>> = row.try_get("previewSeenAt")?;
    let previewed: Option<String> = row.try_get("previewedRecipient")?;
    let recipient = NoticeAddress::of_row(row, read)?.recipient();
    Ok(is_enabled
        && preview_seen_at.is_some()
        && recipient.is_some()
        && previewed.and_then(|stored| read(&stored)) == recipient)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(email: Option<&str>, webhook: Option<&str>, page: Option<Uuid>) -> NoticeAddress {
        NoticeAddress {
            email: email.map(str::to_string),
            webhook_url: webhook.map(str::to_string),
            status_page_id: page,
        }
    }

    #[test]
    fn a_notice_tells_exactly_one_recipient() {
        let page = Uuid::from_u128(0x0f00_0000_0000_4000_8000_0000_0000_00c1);
        let email = address(Some("Ops@Example.com"), None, None);
        assert_eq!(email.channel(), Some(NoticeChannel::Email));
        assert_eq!(email.recipient().as_deref(), Some("email:ops@example.com"));
        assert_eq!(email.address(), "Ops@Example.com");
        let webhook = address(None, Some("https://hooks.example.com/In"), None);
        assert_eq!(
            webhook.recipient().as_deref(),
            Some("webhook:https://hooks.example.com/In")
        );
        let status_page = address(None, None, Some(page));
        assert_eq!(status_page.recipient(), Some(format!("statusPage:{page}")));
        assert_eq!(status_page.address(), "");
        assert_eq!(
            [&email, &webhook, &status_page]
                .map(|notice| notice.channel().map(NoticeChannel::name)),
            [Some("Email"), Some("Webhook"), Some("Status Page")]
        );
        for nobody in [
            address(None, None, None),
            address(
                Some("a@example.com"),
                Some("https://hooks.example.com"),
                None,
            ),
            address(Some("a@example.com"), None, Some(page)),
        ] {
            assert_eq!(nobody.channel(), None);
            assert_eq!(nobody.recipient(), None);
        }
        assert!(!format!("{webhook:?}").contains("hooks.example.com"));
        let rec_map = serde_json::json!({
            "email": "  ops@example.test  ",
            "statusPageId": null
        });
        let from_rec = NoticeAddress::of_record(rec_map.as_object().unwrap_or(&Map::new()));
        assert_eq!(from_rec.channel(), Some(NoticeChannel::Email));
        let page_map = serde_json::json!({
            "statusPageId": page.to_string()
        });
        let from_page = NoticeAddress::of_record(page_map.as_object().unwrap_or(&Map::new()));
        assert_eq!(from_page.channel(), Some(NoticeChannel::StatusPage));
    }

    #[tokio::test]
    async fn openstack_notices_of_row_and_is_notice_armed_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let row = sqlx::query(
            r#"SELECT 'ops@example.com'::text AS "email",
                      NULL::text AS "webhookUrl",
                      NULL::uuid AS "statusPageId",
                      TRUE AS "isEnabled",
                      NOW() AS "previewSeenAt",
                      'email:ops@example.com'::text AS "previewedRecipient""#,
        )
        .fetch_one(&pool)
        .await?;
        let identity = |raw: &str| Some(raw.to_string());
        assert!(is_notice_armed(&row, &identity)?);
        let row_unarmed = sqlx::query(
            r#"SELECT NULL::text AS "email",
                      'https://hooks.example.com/a'::text AS "webhookUrl",
                      NULL::uuid AS "statusPageId",
                      TRUE AS "isEnabled",
                      NOW() AS "previewSeenAt",
                      'webhook:https://hooks.example.com/other'::text AS "previewedRecipient""#,
        )
        .fetch_one(&pool)
        .await?;
        assert!(!is_notice_armed(&row_unarmed, &identity)?);
        Ok(())
    }
}
