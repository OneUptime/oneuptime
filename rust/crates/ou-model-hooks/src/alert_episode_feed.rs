//! An entry on an alert episode's feed (Node's
//! `AlertEpisodeFeedService.createAlertEpisodeFeedItem`,
//! `Common/Server/Services/AlertEpisodeFeedService.ts`): written as OneUptime on the alert
//! episode's timeline.
//!
//! An entry is a side effect of what happened: one that can't be written is logged, and the change
//! it tells of goes on - unless its writer asks to hear of it
//! ([`AlertEpisodeFeedItem::throw_if_not_written`]), to write it again on a later run.
//!
//! Not yet ported, as it is the workspace engine's (`ou-notifications`): the entry's post to the
//! alert episode's Slack, Microsoft Teams and Mattermost channels (`workspaceNotification`) -
//! posted then or later (`postWorkspaceNotificationLater`).

use crate::feed::{try_create_feed_item, FeedItem, FeedTable};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{DbError, PgRow, PgService};
use serde_json::{Map, Value};

/// An alert episode's feed (`AlertEpisodeFeed`).
pub const ALERT_EPISODE_FEED: FeedTable = FeedTable {
    table: "AlertEpisodeFeed",
    record_column: "alertEpisodeId",
    event_type_column: "alertEpisodeFeedEventType",
};

/// What an alert episode feed entry is (Node's `AlertEpisodeFeedEventType`), as Node stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AlertEpisodeFeedEventType(&'static str);

impl AlertEpisodeFeedEventType {
    /// `EpisodeCreated`.
    pub const EPISODE_CREATED: Self = Self("EpisodeCreated");
    /// `EpisodeStateChanged`.
    pub const EPISODE_STATE_CHANGED: Self = Self("EpisodeStateChanged");
    /// `EpisodeUpdated`.
    pub const EPISODE_UPDATED: Self = Self("EpisodeUpdated");
    /// `AlertAdded`.
    pub const ALERT_ADDED: Self = Self("AlertAdded");
    /// `AlertRemoved`.
    pub const ALERT_REMOVED: Self = Self("AlertRemoved");
    /// `OwnerUserAdded`.
    pub const OWNER_USER_ADDED: Self = Self("OwnerUserAdded");
    /// `OwnerTeamAdded`.
    pub const OWNER_TEAM_ADDED: Self = Self("OwnerTeamAdded");
    /// `OwnerUserRemoved`.
    pub const OWNER_USER_REMOVED: Self = Self("OwnerUserRemoved");
    /// `OwnerTeamRemoved`.
    pub const OWNER_TEAM_REMOVED: Self = Self("OwnerTeamRemoved");
    /// `OwnerNotificationSent`.
    pub const OWNER_NOTIFICATION_SENT: Self = Self("OwnerNotificationSent");
    /// `PrivateNote`.
    pub const PRIVATE_NOTE: Self = Self("PrivateNote");
    /// `RootCause`.
    pub const ROOT_CAUSE: Self = Self("RootCause");
    /// `OnCallPolicy`.
    pub const ON_CALL_POLICY: Self = Self("OnCallPolicy");
    /// `OnCallNotification`.
    pub const ON_CALL_NOTIFICATION: Self = Self("OnCallNotification");
    /// `SeverityChanged`.
    pub const SEVERITY_CHANGED: Self = Self("SeverityChanged");
    /// `LabelRuleExecuted`.
    pub const LABEL_RULE_EXECUTED: Self = Self("LabelRuleExecuted");
    /// `OwnerRuleExecuted`.
    pub const OWNER_RULE_EXECUTED: Self = Self("OwnerRuleExecuted");
    /// `PrivacyRuleExecuted`.
    pub const PRIVACY_RULE_EXECUTED: Self = Self("PrivacyRuleExecuted");
    /// `OnCallRuleExecuted`.
    pub const ON_CALL_RULE_EXECUTED: Self = Self("OnCallRuleExecuted");
    /// `ChannelMemberAdded`.
    pub const CHANNEL_MEMBER_ADDED: Self = Self("ChannelMemberAdded");

    /// The type as Node stores it.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// What a failed write is logged as.
const NOT_WRITTEN: &str = "AlertEpisodeFeedService.createAlertEpisodeFeedItem";

/// One entry for an alert episode's feed, as its writer hands it to `createAlertEpisodeFeedItem`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AlertEpisodeFeedItem {
    /// The alert episode.
    pub alert_episode_id: String,
    /// Its project.
    pub project_id: String,
    /// What the entry is.
    pub event_type: AlertEpisodeFeedEventType,
    /// What it says.
    pub feed_info_in_markdown: String,
    /// What it says beside, folded away.
    pub more_information_in_markdown: Option<String>,
    /// Its colour: Blue500 when none.
    pub display_color: Option<String>,
    /// The person whose change it tells of.
    pub user_id: Option<String>,
    /// When it happened: now when none.
    pub posted_at: Option<DateTime<Utc>>,
    /// The Slack or Microsoft Teams message it was saved from (`SavedChatMessageUtil.toJSON`).
    pub saved_from_chat_message: Option<Value>,
    /// Whether an entry that can't be written fails its writer, after it is logged.
    pub throw_if_not_written: bool,
}

impl AlertEpisodeFeedItem {
    /// An entry of `event_type` on `alert_episode_id`'s feed, in `project_id`, saying
    /// `feed_info_in_markdown`.
    pub fn new(
        alert_episode_id: &str,
        project_id: &str,
        event_type: AlertEpisodeFeedEventType,
        feed_info_in_markdown: impl Into<String>,
    ) -> Self {
        Self {
            alert_episode_id: alert_episode_id.to_string(),
            project_id: project_id.to_string(),
            event_type,
            feed_info_in_markdown: feed_info_in_markdown.into(),
            more_information_in_markdown: None,
            display_color: None,
            user_id: None,
            posted_at: None,
            saved_from_chat_message: None,
            throw_if_not_written: false,
        }
    }

    /// The entry, saying `markdown` beside, folded away.
    #[must_use]
    pub fn more_information(mut self, markdown: impl Into<String>) -> Self {
        self.more_information_in_markdown = Some(markdown.into());
        self
    }

    /// The entry, in `color` (a hex colour).
    #[must_use]
    pub fn display_color(mut self, color: impl Into<String>) -> Self {
        self.display_color = Some(color.into());
        self
    }

    /// The entry, by `user_id`.
    #[must_use]
    pub fn user(mut self, user_id: &str) -> Self {
        self.user_id = Some(user_id.to_string());
        self
    }

    /// The entry, as of `at`.
    #[must_use]
    pub fn posted_at(mut self, at: DateTime<Utc>) -> Self {
        self.posted_at = Some(at);
        self
    }

    /// The entry, saved from the chat message `message` describes.
    #[must_use]
    pub fn saved_from_chat_message(mut self, message: Value) -> Self {
        self.saved_from_chat_message = Some(message);
        self
    }

    /// The entry, failing its writer when it can't be written.
    #[must_use]
    pub fn throw_if_not_written(mut self) -> Self {
        self.throw_if_not_written = true;
        self
    }
}

/// Node's `AlertEpisodeFeedService.createAlertEpisodeFeedItem`: writes `item` as OneUptime. An
/// entry that can't be written is logged and fails nothing - unless it asks to
/// ([`AlertEpisodeFeedItem::throw_if_not_written`]), when the refusal or the failure is returned.
pub async fn create_alert_episode_feed_item(
    service: &PgService,
    item: AlertEpisodeFeedItem,
) -> Result<(), DbError> {
    let throws = item.throw_if_not_written;
    let record_id = item.alert_episode_id.clone();
    let Err(error) = try_write(service, item).await else {
        return Ok(());
    };
    tracing::error!("{NOT_WRITTEN} (alert episode {record_id}): {error}");
    if throws {
        Err(error)
    } else {
        Ok(())
    }
}

/// The entry, checked as Node checks it and written.
async fn try_write(service: &PgService, item: AlertEpisodeFeedItem) -> Result<PgRow, DbError> {
    let refusal = [
        (&item.alert_episode_id, "Alert Episode ID is required"),
        (&item.feed_info_in_markdown, "Log in markdown is required"),
        (&item.project_id, "Project ID is required"),
    ]
    .into_iter()
    .find_map(|(value, refusal)| value.is_empty().then_some(refusal));
    if let Some(refusal) = refusal {
        return Err(DbError::BadData(refusal.to_string()));
    }
    let mut extra = Map::new();
    if let Some(message) = item.saved_from_chat_message {
        extra.insert("savedFromChatMessage".to_string(), message);
    }
    let feed_item = FeedItem {
        record_id: item.alert_episode_id,
        project_id: item.project_id,
        event_type: item.event_type.as_str().to_string(),
        feed_info_in_markdown: item.feed_info_in_markdown,
        more_information_in_markdown: item.more_information_in_markdown,
        display_color: item.display_color,
        user_id: item.user_id,
        posted_at: item
            .posted_at
            .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        extra,
    };
    try_create_feed_item(service, ALERT_EPISODE_FEED, feed_item).await
}
