//! An entry on an incident episode's feed (Node's
//! `IncidentEpisodeFeedService.createIncidentEpisodeFeedItem`,
//! `Common/Server/Services/IncidentEpisodeFeedService.ts`): written as OneUptime on the incident
//! episode's timeline.
//!
//! An entry is a side effect of what happened: one that can't be written is logged, and the change
//! it tells of goes on - unless its writer asks to hear of it
//! ([`IncidentEpisodeFeedItem::throw_if_not_written`]), to write it again on a later run.
//!
//! Not yet ported, as it is the workspace engine's (`ou-notifications`): the entry's post to the
//! incident episode's Slack, Microsoft Teams and Mattermost channels (`workspaceNotification`) -
//! posted then or later (`postWorkspaceNotificationLater`).

use crate::feed::{try_create_feed_item, FeedItem, FeedTable};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{DbError, PgRow, PgService};
use serde_json::{Map, Value};

/// An incident episode's feed (`IncidentEpisodeFeed`).
pub const INCIDENT_EPISODE_FEED: FeedTable = FeedTable {
    table: "IncidentEpisodeFeed",
    record_column: "incidentEpisodeId",
    event_type_column: "incidentEpisodeFeedEventType",
};

/// What an incident episode feed entry is (Node's `IncidentEpisodeFeedEventType`), as Node stores
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IncidentEpisodeFeedEventType(&'static str);

impl IncidentEpisodeFeedEventType {
    /// `EpisodeCreated`.
    pub const EPISODE_CREATED: Self = Self("EpisodeCreated");
    /// `EpisodeStateChanged`.
    pub const EPISODE_STATE_CHANGED: Self = Self("EpisodeStateChanged");
    /// `EpisodeUpdated`.
    pub const EPISODE_UPDATED: Self = Self("EpisodeUpdated");
    /// `IncidentAdded`.
    pub const INCIDENT_ADDED: Self = Self("IncidentAdded");
    /// `IncidentRemoved`.
    pub const INCIDENT_REMOVED: Self = Self("IncidentRemoved");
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
    /// `PublicNote`.
    pub const PUBLIC_NOTE: Self = Self("PublicNote");
    /// `RootCause`.
    pub const ROOT_CAUSE: Self = Self("RootCause");
    /// `RemediationNotes`.
    pub const REMEDIATION_NOTES: Self = Self("RemediationNotes");
    /// `PostmortemNote`.
    pub const POSTMORTEM_NOTE: Self = Self("PostmortemNote");
    /// `OnCallPolicy`.
    pub const ON_CALL_POLICY: Self = Self("OnCallPolicy");
    /// `OnCallNotification`.
    pub const ON_CALL_NOTIFICATION: Self = Self("OnCallNotification");
    /// `SeverityChanged`.
    pub const SEVERITY_CHANGED: Self = Self("SeverityChanged");
    /// `SubscriberNotificationSent`.
    pub const SUBSCRIBER_NOTIFICATION_SENT: Self = Self("SubscriberNotificationSent");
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
    /// `PublicNoteApproval`.
    pub const PUBLIC_NOTE_APPROVAL: Self = Self("PublicNoteApproval");

    /// The type as Node stores it.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// What a failed write is logged as.
const NOT_WRITTEN: &str = "IncidentEpisodeFeedService.createIncidentEpisodeFeedItem";

/// One entry for an incident episode's feed, as its writer hands it to
/// `createIncidentEpisodeFeedItem`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct IncidentEpisodeFeedItem {
    /// The incident episode.
    pub incident_episode_id: String,
    /// Its project.
    pub project_id: String,
    /// What the entry is.
    pub event_type: IncidentEpisodeFeedEventType,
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

impl IncidentEpisodeFeedItem {
    /// An entry of `event_type` on `incident_episode_id`'s feed, in `project_id`, saying
    /// `feed_info_in_markdown`.
    pub fn new(
        incident_episode_id: &str,
        project_id: &str,
        event_type: IncidentEpisodeFeedEventType,
        feed_info_in_markdown: impl Into<String>,
    ) -> Self {
        Self {
            incident_episode_id: incident_episode_id.to_string(),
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

/// Node's `IncidentEpisodeFeedService.createIncidentEpisodeFeedItem`: writes `item` as OneUptime.
/// An entry that can't be written is logged and fails nothing - unless it asks to
/// ([`IncidentEpisodeFeedItem::throw_if_not_written`]), when the refusal or the failure is
/// returned.
pub async fn create_incident_episode_feed_item(
    service: &PgService,
    item: IncidentEpisodeFeedItem,
) -> Result<(), DbError> {
    let throws = item.throw_if_not_written;
    let record_id = item.incident_episode_id.clone();
    let Err(error) = try_write(service, item).await else {
        return Ok(());
    };
    tracing::error!("{NOT_WRITTEN} (incident episode {record_id}): {error}");
    if throws {
        Err(error)
    } else {
        Ok(())
    }
}

/// The entry, checked as Node checks it and written.
async fn try_write(service: &PgService, item: IncidentEpisodeFeedItem) -> Result<PgRow, DbError> {
    let refusal = [
        (&item.incident_episode_id, "Incident Episode ID is required"),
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
        record_id: item.incident_episode_id,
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
    try_create_feed_item(service, INCIDENT_EPISODE_FEED, feed_item).await
}
