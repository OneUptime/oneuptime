//! Table descriptor, event types, and API-key author metadata for an incident's feed
//! (`IncidentFeed`).
//!
//! Entries are written — and posted to Slack, Microsoft Teams, Mattermost and Matrix with Created
//! card redrawing — through [`crate::record_entries::RecordFeeds`].

use crate::feed::FeedTable;
use crate::js;
use ou_db_pg::InteractionProps;

/// An incident's feed (`IncidentFeed`).
pub const INCIDENT_FEED: FeedTable = FeedTable {
    table: "IncidentFeed",
    record_column: "incidentId",
    event_type_column: "incidentFeedEventType",
};

/// What a key with no name is called (`UNNAMED_API_KEY_NAME`).
pub const UNNAMED_API_KEY_NAME: &str = "API key";

/// The most of a key's name an entry keeps (`ColumnLength.ShortText`).
const KEY_NAME_LENGTH: usize = 100;

/// What an incident feed entry is (Node's `IncidentFeedEventType`), as Node stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IncidentFeedEventType(&'static str);

impl IncidentFeedEventType {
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
    /// `IncidentCreated`.
    pub const INCIDENT_CREATED: Self = Self("IncidentCreated");
    /// `IncidentStateChanged`.
    pub const INCIDENT_STATE_CHANGED: Self = Self("IncidentStateChanged");
    /// `PrivateNote`.
    pub const PRIVATE_NOTE: Self = Self("PrivateNote");
    /// `IncidentUpdated`.
    pub const INCIDENT_UPDATED: Self = Self("IncidentUpdated");
    /// `RootCause`.
    pub const ROOT_CAUSE: Self = Self("RootCause");
    /// `RemediationNotes`.
    pub const REMEDIATION_NOTES: Self = Self("RemediationNotes");
    /// `PostmortemNote`.
    pub const POSTMORTEM_NOTE: Self = Self("PostmortemNote");
    /// `OwnerUserRemoved`.
    pub const OWNER_USER_REMOVED: Self = Self("OwnerUserRemoved");
    /// `OwnerTeamRemoved`.
    pub const OWNER_TEAM_REMOVED: Self = Self("OwnerTeamRemoved");
    /// `OnCallPolicy`.
    pub const ON_CALL_POLICY: Self = Self("OnCallPolicy");
    /// `OnCallNotification`.
    pub const ON_CALL_NOTIFICATION: Self = Self("OnCallNotification");
    /// `IncidentMemberAdded`.
    pub const INCIDENT_MEMBER_ADDED: Self = Self("IncidentMemberAdded");
    /// `IncidentMemberRemoved`.
    pub const INCIDENT_MEMBER_REMOVED: Self = Self("IncidentMemberRemoved");
    /// `AlertLinked`.
    pub const ALERT_LINKED: Self = Self("AlertLinked");
    /// `AlertUnlinked`.
    pub const ALERT_UNLINKED: Self = Self("AlertUnlinked");
    /// `LabelRuleExecuted`.
    pub const LABEL_RULE_EXECUTED: Self = Self("LabelRuleExecuted");
    /// `OwnerRuleExecuted`.
    pub const OWNER_RULE_EXECUTED: Self = Self("OwnerRuleExecuted");
    /// `PrivacyRuleExecuted`.
    pub const PRIVACY_RULE_EXECUTED: Self = Self("PrivacyRuleExecuted");
    /// `OnCallRuleExecuted`.
    pub const ON_CALL_RULE_EXECUTED: Self = Self("OnCallRuleExecuted");
    /// `EpisodeNotOpened`: a grouping rule matched the incident but could not open an episode
    /// for it, and why.
    pub const EPISODE_NOT_OPENED: Self = Self("EpisodeNotOpened");
    /// `AutoRemediation`.
    pub const AUTO_REMEDIATION: Self = Self("AutoRemediation");
    /// `VideoCallStarted`.
    pub const VIDEO_CALL_STARTED: Self = Self("VideoCallStarted");
    /// `VideoCallFailed`.
    pub const VIDEO_CALL_FAILED: Self = Self("VideoCallFailed");
    /// `VideoCallTranscriptAdded`.
    pub const VIDEO_CALL_TRANSCRIPT_ADDED: Self = Self("VideoCallTranscriptAdded");
    /// `VideoCallTranscriptRemoved`.
    pub const VIDEO_CALL_TRANSCRIPT_REMOVED: Self = Self("VideoCallTranscriptRemoved");
    /// `VideoCallSummary`: what OneUptime AI read in a call's transcript.
    pub const VIDEO_CALL_SUMMARY: Self = Self("VideoCallSummary");
    /// `ChannelMemberAdded`.
    pub const CHANNEL_MEMBER_ADDED: Self = Self("ChannelMemberAdded");
    /// `PublicNoteApproval`.
    pub const PUBLIC_NOTE_APPROVAL: Self = Self("PublicNoteApproval");

    /// The type as Node stores it.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// The project API key a change was made with, when no person made it (Node's
/// `FeedApiKeyActor`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FeedApiKeyActor {
    /// The key.
    pub api_key_id: Option<String>,
    /// Its name when the change was made.
    pub api_key_name: Option<String>,
}

impl FeedApiKeyActor {
    /// The key `api_key_id`, named `api_key_name`.
    pub fn new(api_key_id: &str, api_key_name: Option<&str>) -> Self {
        Self {
            api_key_id: Some(api_key_id.to_string()),
            api_key_name: api_key_name.map(str::to_string),
        }
    }

    /// Node's `FeedApiKeyActorUtil.fromProps`: the project API key a write was made with by
    /// no person, named as it was then - "API key" for one with no name - and kept to 100
    /// characters. Nobody for a person's write, or one made with no key.
    pub fn from_props(props: &InteractionProps) -> Self {
        let is_person = props.user_id.as_deref().is_some_and(|id| !id.is_empty());
        let key = props.api_key_id.as_deref().filter(|id| !id.is_empty());
        match (is_person, key) {
            (false, Some(api_key_id)) => {
                let name = js::trim(props.api_key_name.as_deref().unwrap_or_default());
                let name = if name.is_empty() {
                    UNNAMED_API_KEY_NAME
                } else {
                    name
                };
                Self::new(api_key_id, Some(js::slice(name, KEY_NAME_LENGTH)))
            }
            _ => Self::default(),
        }
    }
}
