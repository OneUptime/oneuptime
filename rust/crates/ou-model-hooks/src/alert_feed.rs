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
