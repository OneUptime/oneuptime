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
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The color of a root cause analysis on a feed (Node's `Blue500`).
const ROOT_CAUSE_FEED_COLOR: &str = "#3b82f6";

/// Posts the analysis of run `run_id` on the feed of `record`, the incident or alert it is
/// about. The record's channels hear of it when `is_told_in_channels`: one that found no cause
/// waits on the timeline for whoever looks, and calls nobody.
pub(crate) async fn post_root_cause(
    pool: &PgPool,
    record: &WorkspaceRecord,
    run_id: Uuid,
    analysis: &str,
    at: DateTime<Utc>,
    is_told_in_channels: bool,
) {
    let event_type = match record.event_type {
        WorkspaceEventType::Alert => AlertFeedEventType::ROOT_CAUSE.as_str(),
        _ => IncidentFeedEventType::ROOT_CAUSE.as_str(),
    };
    let mut entry = RecordEntry::new(event_type, analysis)
        .color(ROOT_CAUSE_FEED_COLOR)
        .at(at)
        .of_ai_run(&run_id.to_string());
    if is_told_in_channels {
        entry = entry.posted();
    }
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    );
    // One that could not be written is logged there.
    installed_record_feeds().write(&db, record, entry).await;
}
