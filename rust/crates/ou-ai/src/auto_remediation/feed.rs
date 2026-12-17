//! What is said of a fix on the feed of the incident or alert it is for, and in that record's
//! Slack, Microsoft Teams and Mattermost channels (each Node runner's `postFeedItem`).
//!
//! An entry is a side effect of what happened to the fix: one that cannot be written or posted
//! is logged, and the fix stays as it was settled.

use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceRecord, WorkspaceUpdateKind,
};
use ou_model_hooks::alert_feed::{AlertFeedEventType, ALERT_FEED};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use ou_model_hooks::incident_feed::{IncidentFeedEventType, INCIDENT_FEED};

use super::suggestion::{Subject, Suggestion};
use super::RemediationServices;

/// `Indigo500`: the colour of what OneUptime AI says of a fix.
pub const INDIGO_500: &str = "#6366f1";

/// One thing said of a fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixNote {
    /// What it says, in Markdown.
    pub markdown: String,
    /// What it says beside, folded away on the feed and never posted to the channels.
    pub more_information: Option<String>,
    /// Its colour.
    pub color: &'static str,
    /// Whether it is posted to the record's channels too (`pingWorkspace`).
    pub posts_to_channels: bool,
}

impl FixNote {
    /// `markdown`, on the feed alone.
    pub fn on_the_feed(markdown: impl Into<String>) -> Self {
        Self {
            markdown: markdown.into(),
            more_information: None,
            color: INDIGO_500,
            posts_to_channels: false,
        }
    }

    /// `markdown`, on the feed and in the record's channels.
    pub fn told(markdown: impl Into<String>) -> Self {
        Self {
            posts_to_channels: true,
            ..Self::on_the_feed(markdown)
        }
    }

    /// The same, in `color`.
    #[must_use]
    pub fn in_color(mut self, color: &'static str) -> Self {
        self.color = color;
        self
    }
}

/// Says `note` of `suggestion` on its incident's feed, else its alert's, and in that record's
/// channels when it is to be told there. A fix for neither has nowhere to say it.
pub async fn say(services: &RemediationServices, suggestion: &Suggestion, note: FixNote) {
    let Some(subject) = suggestion.subject() else {
        return;
    };
    let (feed, record_id, event_type, workspace) = match subject {
        Subject::Incident(id) => (
            INCIDENT_FEED,
            id,
            IncidentFeedEventType::AUTO_REMEDIATION.as_str(),
            WorkspaceEventType::Incident,
        ),
        Subject::Alert(id) => (
            ALERT_FEED,
            id,
            AlertFeedEventType::AUTO_REMEDIATION.as_str(),
            WorkspaceEventType::Alert,
        ),
    };
    let item = FeedItem {
        record_id: record_id.to_string(),
        project_id: suggestion.project_id.to_string(),
        event_type: event_type.to_string(),
        feed_info_in_markdown: note.markdown.clone(),
        more_information_in_markdown: note.more_information,
        display_color: Some(note.color.to_string()),
        ..FeedItem::default()
    };
    // Node posts an entry once it is written: one that is not is not told either.
    let is_written = create_feed_item(&services.db, feed, item).await.is_some();
    if is_written && note.posts_to_channels {
        let record = WorkspaceRecord::new(
            suggestion.project_id.to_string(),
            workspace,
            record_id.to_string(),
        );
        let mut message = WorkspaceMessage::new(record, note.markdown);
        // Posted where a rule wants OneUptime AI's updates.
        message.update_kinds = Some(vec![WorkspaceUpdateKind::Ai]);
        services.messaging.post_message(&message).await;
    }
}
