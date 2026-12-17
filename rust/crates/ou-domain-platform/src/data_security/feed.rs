//! What a store's and an issue's timelines say (Node's `DataStoreFeedService`,
//! `DataSecurityIssueFeedService` and the feed lines of `DataStoreService.ts`, at
//! `9d77202ce4e`).

use chrono::{DateTime, Utc};
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, record_markdown_link, FeedItem, FeedTable};
use ou_model_hooks::DashboardUrl;
use sqlx::PgPool;
use uuid::Uuid;

/// `Red500`.
pub const RED_500: &str = "#ef4444";
/// `Orange500`.
pub const ORANGE_500: &str = "#f97316";
/// `Yellow500`.
pub const YELLOW_500: &str = "#ffbf53";
/// `Green500`.
pub const GREEN_500: &str = "#22c55e";
/// `Blue500`.
pub const BLUE_500: &str = "#3b82f6";
/// `Gray500`.
pub const GRAY_500: &str = "#6b7280";

/// A store's timeline.
pub const DATA_STORE_FEED: FeedTable = FeedTable {
    table: "DataStoreFeed",
    record_column: "dataStoreId",
    event_type_column: "dataStoreFeedEventType",
};

/// An issue's timeline.
pub const ISSUE_FEED: FeedTable = FeedTable {
    table: "DataSecurityIssueFeed",
    record_column: "dataSecurityIssueId",
    event_type_column: "dataSecurityIssueFeedEventType",
};

/// One line of an issue's timeline.
#[derive(Debug, Clone, Copy)]
pub struct IssueLine<'a> {
    /// `DataSecurityIssueFeedEventType`.
    pub event_type: &'a str,
    /// Its colour.
    pub color: &'a str,
    /// What it says.
    pub markdown: &'a str,
}

/// Writes `line` on the issue's timeline, never failing what it tells of.
pub async fn write_issue_line(
    service: &PgService,
    project_id: Uuid,
    issue_id: Uuid,
    line: IssueLine<'_>,
    user_id: Option<&str>,
) {
    create_feed_item(
        service,
        ISSUE_FEED,
        FeedItem {
            record_id: issue_id.to_string(),
            project_id: project_id.to_string(),
            event_type: line.event_type.to_string(),
            feed_info_in_markdown: line.markdown.to_string(),
            display_color: Some(line.color.to_string()),
            user_id: user_id.map(str::to_string),
            ..FeedItem::default()
        },
    )
    .await;
}

/// The address of a store's page in Data Security (`getDataStoreLinkInDashboard`).
pub fn store_link(dashboard: &DashboardUrl, project_id: Uuid, data_store_id: Uuid) -> String {
    dashboard.add_route(&format!(
        "/{project_id}/data-security/stores/{data_store_id}"
    ))
}

/// The address of an issue's page (`getIssueLinkInDashboard`).
pub fn issue_link(dashboard: &DashboardUrl, project_id: Uuid, issue_id: Uuid) -> String {
    dashboard.add_route(&format!("/{project_id}/data-security/issues/{issue_id}"))
}

/// `getDataStoreMarkdownLink`: `[Data Store customers-prod](...)`.
pub async fn store_markdown_link(
    pool: &PgPool,
    dashboard: &DashboardUrl,
    project_id: Uuid,
    data_store_id: Uuid,
) -> MarkdownText {
    let name: Option<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "DataStore" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    record_markdown_link(
        "Data Store",
        &name.unwrap_or_default(),
        &store_link(dashboard, project_id, data_store_id),
    )
}

/// Why a store left the everyday lists, or that it is back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreEvent<'a> {
    /// Its source no longer lists it (`writeArchivedFeed`).
    Archived {
        /// `DataStore.discoveredFrom`.
        discovered_from: &'a str,
    },
    /// Discovery found it again (`writeRestoredFeed`).
    Restored,
}

/// Writes on a store's timeline that it was archived, or found again.
pub async fn write_store_event(
    service: &PgService,
    pool: &PgPool,
    dashboard: &DashboardUrl,
    project_id: Uuid,
    data_store_id: Uuid,
    event: StoreEvent<'_>,
) {
    let link = store_markdown_link(pool, dashboard, project_id, data_store_id).await;
    let link = [MarkdownArg::Markdown(&link)];
    let (event_type, color, line) = match event {
        StoreEvent::Archived { discovered_from } => {
            let gone = match discovered_from {
                "Cloud inventory" => {
                    " is gone from its cloud account's inventory, so it was archived."
                }
                "Database product" => {
                    " is no longer a database server in Databases, so it was archived."
                }
                "Service map" => {
                    " is no longer seen in any service's traces, so it was archived."
                }
                "OneUptime" => {
                    " no longer holds any of this project's data, so it was archived."
                }
                _ => " is no longer listed by its source, so it was archived.",
            };
            let after =
                format!("{gone} Its history is kept, and it comes back on its own once it is found again.");
            (
                "DataStoreArchived",
                YELLOW_500,
                FeedMarkdown::template(&["🗄️ ", after.as_str()], &link),
            )
        }
        StoreEvent::Restored => (
            "DataStoreRestored",
            BLUE_500,
            FeedMarkdown::template(
                &[
                    "♻️ ",
                    " was found again, so it is back among the data stores.",
                ],
                &link,
            ),
        ),
    };
    create_feed_item(
        service,
        DATA_STORE_FEED,
        FeedItem {
            record_id: data_store_id.to_string(),
            project_id: project_id.to_string(),
            event_type: event_type.to_string(),
            feed_info_in_markdown: line.as_str().to_string(),
            display_color: Some(color.to_string()),
            ..FeedItem::default()
        },
    )
    .await;
}

/// `getDateAsUserFriendlyFormattedString`, as the server writes a time: `Nov 21, 2026, 2:10 PM
/// UTC`.
pub fn friendly_time(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %-I:%M %p UTC").to_string()
}
