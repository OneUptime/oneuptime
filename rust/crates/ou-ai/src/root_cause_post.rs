//! Where the analysis of a finished investigation goes (#17973): onto the feed of the incident
//! or alert it is about and, unless it found no cause, to that record's Slack, Microsoft Teams,
//! Mattermost and Matrix channels, as every other entry of the feed gets there.

use crate::remediation::installed_record_feeds;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::record_entries::RecordEntry;
use ou_notifications::notification_line;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The color of a root cause analysis on a feed (Node's `Blue500`).
const ROOT_CAUSE_FEED_COLOR: &str = "#3b82f6";

/// What the channels of the record hear of its analysis.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RootCauseNews {
    /// They hear of it. One that found no cause waits on the timeline for whoever looks, and
    /// calls nobody.
    pub(crate) is_told_in_channels: bool,
    /// It is the second one of an incident: under its heading it says why it was written, and so
    /// does the message's notification.
    pub(crate) is_second_look: bool,
}

/// Posts the analysis of run `run_id` on the feed of `record`, the incident or alert it is
/// about.
pub(crate) async fn post_root_cause(
    pool: &PgPool,
    record: &WorkspaceRecord,
    run_id: Uuid,
    analysis: &str,
    at: DateTime<Utc>,
    news: RootCauseNews,
) {
    let event_type = match record.event_type {
        WorkspaceEventType::Alert => AlertFeedEventType::ROOT_CAUSE.as_str(),
        _ => IncidentFeedEventType::ROOT_CAUSE.as_str(),
    };
    let mut entry = RecordEntry::new(event_type, analysis)
        .color(ROOT_CAUSE_FEED_COLOR)
        .at(at)
        .of_ai_run(&run_id.to_string());
    if news.is_told_in_channels {
        entry = entry.posted();
    }
    if news.is_told_in_channels && news.is_second_look {
        // The heading alone would read like the first one again. What ends with a colon is told
        // with the paragraph after it.
        let introduced = analysis.replacen("\n\n", ":\n\n", 1);
        entry = entry.notified_as(notification_line(&introduced));
    }
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    // One that could not be written is logged there.
    installed_record_feeds().write(&db, record, entry).await;
}
