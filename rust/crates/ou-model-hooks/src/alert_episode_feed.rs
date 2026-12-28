//! Table descriptor and event types for an alert episode's feed (`AlertEpisodeFeed`).
//!
//! Entries are written — and posted to Slack, Microsoft Teams, Mattermost and Matrix with Created
//! card redrawing — through [`crate::record_entries::RecordFeeds`].

use crate::feed::FeedTable;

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
