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
    #[cfg(any(test, feature = "testing"))]
    pub const EPISODE_CREATED: Self = Self("EpisodeCreated");
    /// `EpisodeUpdated`.
    pub const EPISODE_UPDATED: Self = Self("EpisodeUpdated");
    /// `PrivateNote`.
    #[cfg(any(test, feature = "testing"))]
    pub const PRIVATE_NOTE: Self = Self("PrivateNote");
    /// `OnCallPolicy`.
    pub const ON_CALL_POLICY: Self = Self("OnCallPolicy");
    /// `OnCallNotification`.
    pub const ON_CALL_NOTIFICATION: Self = Self("OnCallNotification");
    /// `ChannelMemberAdded`.
    #[cfg(any(test, feature = "testing"))]
    pub const CHANNEL_MEMBER_ADDED: Self = Self("ChannelMemberAdded");

    /// The type as Node stores it.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}
