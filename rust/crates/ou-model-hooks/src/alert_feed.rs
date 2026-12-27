//! Table descriptor and event types for an alert's feed (`AlertFeed`).
//!
//! Entries are written — and posted to Slack, Microsoft Teams, Mattermost and Matrix with Created
//! card redrawing — through [`crate::record_entries::RecordFeeds`].

use crate::feed::FeedTable;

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
    /// `AlertCreated`.
    pub const ALERT_CREATED: Self = Self("AlertCreated");
    /// `PrivateNote`.
    #[cfg(any(test, feature = "testing"))]
    pub const PRIVATE_NOTE: Self = Self("PrivateNote");
    /// `AlertUpdated`.
    pub const ALERT_UPDATED: Self = Self("AlertUpdated");
    /// `RootCause`.
    pub const ROOT_CAUSE: Self = Self("RootCause");
    /// `OnCallPolicy`.
    pub const ON_CALL_POLICY: Self = Self("OnCallPolicy");
    /// `EpisodeNotOpened`.
    pub const EPISODE_NOT_OPENED: Self = Self("EpisodeNotOpened");
    /// `IncidentRuleExecuted`.
    pub const INCIDENT_RULE_EXECUTED: Self = Self("IncidentRuleExecuted");
    /// `AutoRemediation`.
    pub const AUTO_REMEDIATION: Self = Self("AutoRemediation");
    /// `ChannelMemberAdded`.
    #[cfg(any(test, feature = "testing"))]
    pub const CHANNEL_MEMBER_ADDED: Self = Self("ChannelMemberAdded");

    /// The type as Node stores it.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}
