//! Table descriptor and event types for an incident episode's feed (`IncidentEpisodeFeed`).
//!
//! Entries are written — and posted to Slack, Microsoft Teams, Mattermost and Matrix with Created
//! card redrawing — through [`crate::record_entries::RecordFeeds`].

use crate::feed::FeedTable;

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
