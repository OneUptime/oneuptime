//! An entry on a case's timeline, as Node's `SecurityCaseFeedService.createSecurityCaseFeedItem`
//! writes it: as OneUptime, posted now unless said, blue unless said, and never failing what it
//! records - a failure is logged and dropped.

use super::common::{date_text, now, object, table};
use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Value};

/// An entry about a response action: a block made, lifted or enforced
/// (`SecurityCaseFeedEventType.ResponseAction`).
pub const EVENT_RESPONSE_ACTION: &str = "ResponseAction";

/// The color of an entry that says none (`Blue500`).
pub const DEFAULT_DISPLAY_COLOR: &str = "#3b82f6";

/// An entry on a case's timeline.
#[derive(Debug, Clone, Copy)]
pub struct SecurityCaseFeedItem<'a> {
    /// The case's project.
    pub project_id: &'a str,
    /// The case.
    pub security_case_id: &'a str,
    /// What happened, as Markdown: an empty one writes nothing.
    pub feed_info_in_markdown: &'a str,
    /// What kind of entry it is (`SecurityCaseFeedEventType`).
    pub event_type: &'a str,
    /// More of it, as Markdown, when there is more.
    pub more_information_in_markdown: Option<&'a str>,
    /// Its color, blue unless said.
    pub display_color: Option<&'a str>,
    /// The person it is about, if any.
    pub user_id: Option<&'a str>,
    /// When it happened, now unless said.
    pub posted_at: Option<DateTime<Utc>>,
}

/// Writes `item` on its case's timeline as OneUptime, through `service`; never failing
/// (`createSecurityCaseFeedItem`).
pub async fn create_security_case_feed_item(service: &PgService, item: &SecurityCaseFeedItem<'_>) {
    if let Err(error) = write_security_case_feed_item(service, item).await {
        let case = item.security_case_id;
        let message =
            format!("SecurityCaseFeedService: could not write a feed item for case {case}:");
        tracing::error!(error = %error, "{message}");
    }
}

/// [`create_security_case_feed_item`] for whoever writes it again later.
///
/// # Errors
///
/// When it cannot be written.
pub(crate) async fn write_security_case_feed_item(
    service: &PgService,
    item: &SecurityCaseFeedItem<'_>,
) -> Result<(), DbError> {
    if item.feed_info_in_markdown.is_empty() {
        return Ok(());
    }
    let posted_at = item.posted_at.unwrap_or_else(now);
    let mut record = object([
        ("projectId", json!(item.project_id)),
        ("securityCaseId", json!(item.security_case_id)),
        ("feedInfoInMarkdown", json!(item.feed_info_in_markdown)),
        ("securityCaseFeedEventType", json!(item.event_type)),
        (
            "displayColor",
            json!(item.display_color.unwrap_or(DEFAULT_DISPLAY_COLOR)),
        ),
        ("postedAt", json!(date_text(posted_at))),
    ]);
    let optional = [
        (
            "moreInformationInMarkdown",
            item.more_information_in_markdown,
        ),
        ("userId", item.user_id),
    ];
    for (column, value) in optional {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            record.insert(column.to_string(), Value::String(value.to_string()));
        }
    }
    let feed = table("SecurityCaseFeed")?;
    service
        .create(feed, record, &InteractionProps::root(), Vec::new())
        .await
        .map(|_| ())
}
