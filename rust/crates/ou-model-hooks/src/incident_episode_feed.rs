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
    #[cfg(any(test, feature = "testing"))]
    pub const EPISODE_CREATED: Self = Self("EpisodeCreated");
    /// `PrivateNote`.
    #[cfg(any(test, feature = "testing"))]
    pub const PRIVATE_NOTE: Self = Self("PrivateNote");
    /// `OnCallPolicy`.
    pub const ON_CALL_POLICY: Self = Self("OnCallPolicy");
    /// `OnCallNotification`.
    pub const ON_CALL_NOTIFICATION: Self = Self("OnCallNotification");
    /// `PublicNoteApproval`.
    #[cfg(any(test, feature = "testing"))]
    pub const PUBLIC_NOTE_APPROVAL: Self = Self("PublicNoteApproval");

    /// The type as Node stores it.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}
