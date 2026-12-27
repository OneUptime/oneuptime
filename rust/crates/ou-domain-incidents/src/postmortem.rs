//! The feed items of state changes, and `FileOwnership`'s check of a note's attachment.

use crate::state::{DomainError, FeedItemRecord, FileRecord, IncidentsStore};
use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use uuid::Uuid;

fn state_change_feed_markdown(state_name: &str) -> String {
    FeedMarkdown::template(
        &["State changed to **", "**."],
        &[MarkdownArg::Text(state_name)],
    )
    .into_string()
}

/// Creates batched state change feed items (`createStateChangeFeedItems`), one per record,
/// credited to the user given with it. Wired from `StateTimelineEngine::transition_state`
/// (`#14421` Finding 3).
pub async fn create_state_change_feed_items(
    store: &dyn IncidentsStore,
    project_id: &str,
    record_kind: &str,
    entries: Vec<(String, String, Option<String>)>,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    if entries.is_empty() {
        return Ok(());
    }
    let items = entries
        .into_iter()
        .map(|(record_id, state_name, user_id)| FeedItemRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_lowercase(),
            record_kind: record_kind.to_string(),
            record_id: record_id.to_lowercase(),
            feed_info_in_markdown: state_change_feed_markdown(&state_name),
            user_id,
            event_type: "StateChanged".to_string(),
            created_at: now,
        })
        .collect();
    store.append_feed_items(items).await
}

/// Enforces `FileOwnership.findProjectAttachment`: verifies `file_id` is listed in
/// `attached_file_ids` AND that the stored file belongs to `project_id`. Masks all failures
/// as `404 Attachment not found`.
pub async fn find_project_attachment(
    store: &dyn IncidentsStore,
    attached_file_ids: &[String],
    file_id: &str,
    project_id: &str,
) -> Result<FileRecord, DomainError> {
    if !attached_file_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(file_id))
    {
        return Err(DomainError::NotFound("Attachment not found".to_string()));
    }
    let file = store
        .get_file(file_id)
        .await?
        .filter(|f| f.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotFound("Attachment not found".to_string()))?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::state_change_feed_markdown;

    #[test]
    fn state_change_feed_escapes_state_name_as_text() {
        assert_eq!(
            state_change_feed_markdown("Investigating"),
            "State changed to **Investigating**."
        );
        let md = state_change_feed_markdown("[Fixed](https://evil.example) <!channel>");
        assert!(md.contains("\\[Fixed\\]"), "{md}");
        assert!(!md.contains("<!channel>"), "{md}");
    }
}
