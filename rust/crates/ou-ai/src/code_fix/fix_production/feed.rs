//! What a production check says on an incident's or an alert's feed once a fix opened from it is
//! decided (Node's `FixProductionFeed`): a note beside the investigation that asked for the fix,
//! so the incident's own timeline shows whether its fix worked. Posted as the other notes
//! OneUptime's fixes leave, with no chat message: the incident is usually long resolved.

use ou_db_pg::PgService;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::alert_feed::{create_alert_feed_item, AlertFeedEventType, AlertFeedItem};
use ou_model_hooks::incident_feed::{
    create_incident_feed_item, IncidentFeedEventType, IncidentFeedItem,
};
use uuid::Uuid;

use super::recurrence_verdict::RecurrenceSubjectKind;

/// The colour of a fix that worked (`Green500`).
pub const VERIFIED_NOTE_COLOR: &str = "#22c55e";

/// The colour of one that did not (`Red500`).
pub const REGRESSED_NOTE_COLOR: &str = "#ef4444";

/// "[Pull request #123](…)", or the words alone when there is no address (`pullRequestLink`).
pub fn pull_request_link(number: Option<i64>, url: Option<&str>) -> MarkdownText {
    let label = match number.filter(|number| *number != 0) {
        Some(number) => format!("Pull request #{number}"),
        None => "The pull request".to_string(),
    };
    match url.filter(|url| !url.is_empty()) {
        Some(url) => FeedMarkdown::link(MarkdownArg::Text(&label), url),
        None => FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&label)]),
    }
}

/// Posts `markdown` on the feed of the incident or alert `subject_id` (`postNote`). Best-effort:
/// a note that cannot be written is logged, and the verdict it reports stands.
pub async fn post_note(
    db: &PgService,
    fix_id: Uuid,
    project_id: Uuid,
    kind: RecurrenceSubjectKind,
    subject_id: Uuid,
    color: &str,
    markdown: MarkdownText,
) {
    let written = match kind {
        RecurrenceSubjectKind::Incident => {
            create_incident_feed_item(
                db,
                IncidentFeedItem::new(
                    &subject_id.to_string(),
                    &project_id.to_string(),
                    IncidentFeedEventType::AUTO_REMEDIATION,
                    markdown.into_string(),
                )
                .display_color(color),
            )
            .await
        }
        RecurrenceSubjectKind::Alert => {
            create_alert_feed_item(
                db,
                AlertFeedItem::new(
                    &subject_id.to_string(),
                    &project_id.to_string(),
                    AlertFeedEventType::AUTO_REMEDIATION,
                    markdown.into_string(),
                )
                .display_color(color),
            )
            .await
        }
    };
    if let Err(error) = written {
        tracing::error!(
            "Fix verification: could not post the verdict of fix pull request {fix_id} on {} {subject_id}: {error}",
            kind.as_str()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pull_request_is_linked_when_its_address_is_known() {
        assert_eq!(
            pull_request_link(Some(41), Some("https://github.com/acme/api/pull/41")).as_str(),
            "[Pull request #41](https://github.com/acme/api/pull/41)"
        );
        assert_eq!(pull_request_link(None, None).as_str(), "The pull request");
        assert_eq!(
            pull_request_link(Some(0), Some("")).as_str(),
            "The pull request"
        );
    }
}
