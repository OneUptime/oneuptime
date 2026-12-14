//! An entry on an alert's feed (Node's `AlertFeedService.createAlertFeedItem`,
//! `Common/Server/Services/AlertFeedService.ts`): written as OneUptime on the alert's timeline.
//!
//! An entry is a side effect of what happened: one that can't be written is logged, and the change
//! it tells of goes on - unless its writer asks to hear of it
//! ([`AlertFeedItem::throw_if_not_written`]), to write it again on a later run.
//!
//! Not yet ported, as it is the workspace engine's (`ou-notifications`): the entry's post to the
//! alert's Slack, Microsoft Teams and Mattermost channels (`workspaceNotification`), and the redraw
//! of the alert's Created card after an entry about who is on it
//! (`WorkspaceRecordAnnouncementCard`).

use crate::feed::{try_create_feed_item, FeedItem, FeedTable};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{DbError, PgRow, PgService};
use serde_json::{json, Map, Value};

/// An alert's feed (`AlertFeed`).
pub const ALERT_FEED: FeedTable = FeedTable {
    table: "AlertFeed",
    record_column: "alertId",
    event_type_column: "alertFeedEventType",
};

/// What an alert feed entry is (Node's `AlertFeedEventType`), as Node stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AlertFeedEventType(&'static str);

impl AlertFeedEventType {
    /// `PublicNote`.
    pub const PUBLIC_NOTE: Self = Self("PublicNote");
    /// `SubscriberNotificationSent`.
    pub const SUBSCRIBER_NOTIFICATION_SENT: Self = Self("SubscriberNotificationSent");
    /// `OwnerNotificationSent`.
    pub const OWNER_NOTIFICATION_SENT: Self = Self("OwnerNotificationSent");
    /// `OwnerUserAdded`.
    pub const OWNER_USER_ADDED: Self = Self("OwnerUserAdded");
    /// `OwnerTeamAdded`.
    pub const OWNER_TEAM_ADDED: Self = Self("OwnerTeamAdded");
    /// `AlertCreated`.
    pub const ALERT_CREATED: Self = Self("AlertCreated");
    /// `AlertStateChanged`.
    pub const ALERT_STATE_CHANGED: Self = Self("AlertStateChanged");
    /// `PrivateNote`.
    pub const PRIVATE_NOTE: Self = Self("PrivateNote");
    /// `AlertUpdated`.
    pub const ALERT_UPDATED: Self = Self("AlertUpdated");
    /// `RootCause`.
    pub const ROOT_CAUSE: Self = Self("RootCause");
    /// `RemediationNotes`.
    pub const REMEDIATION_NOTES: Self = Self("RemediationNotes");
    /// `OwnerUserRemoved`.
    pub const OWNER_USER_REMOVED: Self = Self("OwnerUserRemoved");
    /// `OwnerTeamRemoved`.
    pub const OWNER_TEAM_REMOVED: Self = Self("OwnerTeamRemoved");
    /// `OnCallPolicy`.
    pub const ON_CALL_POLICY: Self = Self("OnCallPolicy");
    /// `OnCallNotification`.
    pub const ON_CALL_NOTIFICATION: Self = Self("OnCallNotification");
    /// `AddedToEpisode`.
    pub const ADDED_TO_EPISODE: Self = Self("AddedToEpisode");
    /// `RemovedFromEpisode`.
    pub const REMOVED_FROM_EPISODE: Self = Self("RemovedFromEpisode");
    /// `EpisodeNotOpened`.
    pub const EPISODE_NOT_OPENED: Self = Self("EpisodeNotOpened");
    /// `LinkedToIncident`.
    pub const LINKED_TO_INCIDENT: Self = Self("LinkedToIncident");
    /// `UnlinkedFromIncident`.
    pub const UNLINKED_FROM_INCIDENT: Self = Self("UnlinkedFromIncident");
    /// `LabelRuleExecuted`.
    pub const LABEL_RULE_EXECUTED: Self = Self("LabelRuleExecuted");
    /// `OwnerRuleExecuted`.
    pub const OWNER_RULE_EXECUTED: Self = Self("OwnerRuleExecuted");
    /// `PrivacyRuleExecuted`.
    pub const PRIVACY_RULE_EXECUTED: Self = Self("PrivacyRuleExecuted");
    /// `OnCallRuleExecuted`.
    pub const ON_CALL_RULE_EXECUTED: Self = Self("OnCallRuleExecuted");
    /// `IncidentRuleExecuted`.
    pub const INCIDENT_RULE_EXECUTED: Self = Self("IncidentRuleExecuted");
    /// `AutoRemediation`.
    pub const AUTO_REMEDIATION: Self = Self("AutoRemediation");
    /// `VideoCallStarted`.
    pub const VIDEO_CALL_STARTED: Self = Self("VideoCallStarted");
    /// `VideoCallFailed`.
    pub const VIDEO_CALL_FAILED: Self = Self("VideoCallFailed");
    /// `ChannelMemberAdded`.
    pub const CHANNEL_MEMBER_ADDED: Self = Self("ChannelMemberAdded");

    /// The type as Node stores it.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// What a failed write is logged as.
const NOT_WRITTEN: &str = "AlertFeedService.createAlertFeedItem";

/// One entry for an alert's feed, as its writer hands it to `createAlertFeedItem`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AlertFeedItem {
    /// The alert.
    pub alert_id: String,
    /// Its project.
    pub project_id: String,
    /// What the entry is.
    pub event_type: AlertFeedEventType,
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
    /// The OneUptime AI run it tells of.
    pub ai_run_id: Option<String>,
    /// The Slack or Microsoft Teams message it was saved from (`SavedChatMessageUtil.toJSON`).
    pub saved_from_chat_message: Option<Value>,
    /// Whether an entry that can't be written fails its writer, after it is logged.
    pub throw_if_not_written: bool,
}

impl AlertFeedItem {
    /// An entry of `event_type` on `alert_id`'s feed, in `project_id`, saying
    /// `feed_info_in_markdown`.
    pub fn new(
        alert_id: &str,
        project_id: &str,
        event_type: AlertFeedEventType,
        feed_info_in_markdown: impl Into<String>,
    ) -> Self {
        Self {
            alert_id: alert_id.to_string(),
            project_id: project_id.to_string(),
            event_type,
            feed_info_in_markdown: feed_info_in_markdown.into(),
            more_information_in_markdown: None,
            display_color: None,
            user_id: None,
            posted_at: None,
            ai_run_id: None,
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

    /// The entry, of OneUptime AI's run `ai_run_id`.
    #[must_use]
    pub fn ai_run(mut self, ai_run_id: &str) -> Self {
        self.ai_run_id = Some(ai_run_id.to_string());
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

/// Node's `AlertFeedService.createAlertFeedItem`: writes `item` as OneUptime. An entry that can't
/// be written is logged and fails nothing - unless it asks to
/// ([`AlertFeedItem::throw_if_not_written`]), when the refusal or the failure is returned.
pub async fn create_alert_feed_item(
    service: &PgService,
    item: AlertFeedItem,
) -> Result<(), DbError> {
    let throws = item.throw_if_not_written;
    let record_id = item.alert_id.clone();
    let Err(error) = try_write(service, item).await else {
        return Ok(());
    };
    tracing::error!("{NOT_WRITTEN} (alert {record_id}): {error}");
    if throws {
        Err(error)
    } else {
        Ok(())
    }
}

/// The entry, checked as Node checks it and written.
async fn try_write(service: &PgService, item: AlertFeedItem) -> Result<PgRow, DbError> {
    let refusal = [
        (&item.alert_id, "Alert ID is required"),
        (&item.feed_info_in_markdown, "Log in markdown is required"),
        (&item.project_id, "Project ID is required"),
    ]
    .into_iter()
    .find_map(|(value, refusal)| value.is_empty().then_some(refusal));
    if let Some(refusal) = refusal {
        return Err(DbError::BadData(refusal.to_string()));
    }
    let mut extra = Map::new();
    if let Some(ai_run_id) = item.ai_run_id.filter(|id| !id.is_empty()) {
        extra.insert("aiRunId".to_string(), json!(ai_run_id));
    }
    if let Some(message) = item.saved_from_chat_message {
        extra.insert("savedFromChatMessage".to_string(), message);
    }
    let feed_item = FeedItem {
        record_id: item.alert_id,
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
    try_create_feed_item(service, ALERT_FEED, feed_item).await
}
