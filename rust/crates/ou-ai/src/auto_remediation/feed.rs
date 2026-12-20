//! What is said of a fix on the feed of the incident or alert it is for, and in that record's
//! Slack, Microsoft Teams and Mattermost channels (each Node runner's `postFeedItem`).
//!
//! An entry is a side effect of what happened to the fix: one that cannot be written or posted
//! is logged, and the fix stays as it was settled.

use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceRecord,
    WorkspaceUpdateKind,
};
use ou_db_pg::PgService;
use ou_model_hooks::alert_feed::{AlertFeedEventType, ALERT_FEED};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use ou_model_hooks::incident_feed::{IncidentFeedEventType, INCIDENT_FEED};
use uuid::Uuid;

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
    /// Blocks appended under the Markdown in Slack / Microsoft Teams (`appendMessageBlocks`).
    pub blocks: Vec<WorkspaceMessageBlocks>,
    /// Key under which posted workspace messages are kept to edit in place (`keepPostsAs`).
    pub keep_posts_as: Option<String>,
}

impl FixNote {
    /// `markdown`, on the feed alone.
    pub fn on_the_feed(markdown: impl Into<String>) -> Self {
        Self {
            markdown: markdown.into(),
            more_information: None,
            color: INDIGO_500,
            posts_to_channels: false,
            blocks: Vec::new(),
            keep_posts_as: None,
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

    /// Appends remediation approval blocks and keeps the workspace posts under
    /// `WorkspaceLiveMessageKey.forRemediationFix(suggestion_id)` (`RemediationChatMessage.withFixMessage`).
    #[must_use]
    pub fn with_fix_message(
        mut self,
        suggestion_id: Uuid,
        blocks: Vec<WorkspaceMessageBlocks>,
    ) -> Self {
        if !blocks.is_empty() {
            self.blocks = blocks;
            self.keep_posts_as = Some(super::chat_message::live_message_key(suggestion_id));
        }
        self
    }
}

/// Writes `note` on the feed of `subject`, a record of the project `project_id`: whether it was
/// written.
pub async fn write_entry(
    db: &PgService,
    project_id: Uuid,
    subject: Subject,
    note: &FixNote,
) -> bool {
    let (feed, record_id, event_type) = match subject {
        Subject::Incident(id) => (
            INCIDENT_FEED,
            id,
            IncidentFeedEventType::AUTO_REMEDIATION.as_str(),
        ),
        Subject::Alert(id) => (
            ALERT_FEED,
            id,
            AlertFeedEventType::AUTO_REMEDIATION.as_str(),
        ),
    };
    let item = FeedItem {
        record_id: record_id.to_string(),
        project_id: project_id.to_string(),
        event_type: event_type.to_string(),
        feed_info_in_markdown: note.markdown.clone(),
        more_information_in_markdown: note.more_information.clone(),
        display_color: Some(note.color.to_string()),
        ..FeedItem::default()
    };
    create_feed_item(db, feed, item).await.is_some()
}

/// Says `note` of `suggestion` on its incident's feed, else its alert's, and in that record's
/// channels when it is to be told there. A fix for neither has nowhere to say it.
pub async fn say(services: &RemediationServices, suggestion: &Suggestion, note: FixNote) {
    let Some(subject) = suggestion.subject() else {
        return;
    };
    let (workspace, record_id) = match subject {
        Subject::Incident(id) => (WorkspaceEventType::Incident, id),
        Subject::Alert(id) => (WorkspaceEventType::Alert, id),
    };
    // Node posts an entry once it is written: one that is not is not told either.
    let is_written = write_entry(&services.db, suggestion.project_id, subject, &note).await;
    if is_written && note.posts_to_channels {
        let record = WorkspaceRecord::new(
            suggestion.project_id.to_string(),
            workspace,
            record_id.to_string(),
        );
        let mut message = WorkspaceMessage::new(record, note.markdown);
        // Posted where a rule wants OneUptime AI's updates.
        message.update_kinds = Some(vec![WorkspaceUpdateKind::Ai]);
        if !note.blocks.is_empty() {
            message.blocks = note.blocks;
            message.keep_posts_as = note.keep_posts_as;
        }
        services.messaging.post_message(&message).await;
    }
}
