//! OneUptime AI's changes that nobody works on any more: the server stopped while one was made, or
//! its database was away for longer than what came of a change is written again
//! ([`ou_runtime::again`]). Whether such a change was made is not known, and its proposal says so.

use crate::data_security::feed::{DATA_STORE_FEED, ISSUE_FEED, RED_500};
use chrono::{DateTime, Duration, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map};
use uuid::Uuid;

/// How long a change is worked on at most: far longer than any job that makes one may run.
const WORKED_ON_AT_MOST: Duration = Duration::hours(1);

/// Why such a proposal failed, as it says it.
const NOT_KNOWN: &str = "It is not known whether this change was made: the server stopped while it was being made, or could not save what came of it. Check whether it is in place before you make it yourself.";

/// An ended proposal: its id, its project, its issue and its store when it has them, its title and
/// the preview of its change.
type Ended = (
    Uuid,
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    String,
    Option<String>,
);

/// Ends the proposals whose change was started over an hour before `now` and that still do not say
/// what came of it, and says so on the timelines of their issue and store. How many it ended.
pub(super) async fn end_unfinished_changes(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<usize, sqlx::Error> {
    let ended: Vec<Ended> = sqlx::query_as(
        r#"UPDATE "DataSecurityAiProposal"
           SET "status" = 'Failed', "failedAt" = $1, "failureMessage" = $2,
               "version" = "version" + 1, "updatedAt" = now()
           WHERE "status" = 'Approved' AND "deletedAt" IS NULL
             AND COALESCE("approvedAt", "updatedAt") < $3
           RETURNING "_id", "projectId", "dataSecurityIssueId", "dataStoreId", "title",
                     "changeMarkdown""#,
    )
    .bind(now)
    .bind(NOT_KNOWN)
    .bind(now - WORKED_ON_AT_MOST)
    .fetch_all(&deps.pool)
    .await?;
    let count = ended.len();
    for (proposal, project, issue, store, title, change) in ended {
        tracing::warn!(%proposal, %project, "it is not known whether a change of OneUptime AI's was made");
        let markdown = FeedMarkdown::template(
            &[
                "It is not known whether OneUptime AI's change **",
                "** was made: the server stopped while it was being made, or could not save what came of it. Check whether it is in place before you make it yourself.",
            ],
            &[MarkdownArg::Text(&title)],
        );
        let line = FeedItem {
            project_id: project.to_string(),
            event_type: "AiChangeFailed".to_string(),
            feed_info_in_markdown: markdown.as_str().to_string(),
            more_information_in_markdown: change.filter(|change| !change.is_empty()),
            display_color: Some(RED_500.to_string()),
            ..FeedItem::default()
        };
        if let Some(issue) = issue {
            let line = FeedItem {
                record_id: issue.to_string(),
                extra: Map::from_iter([(
                    "dataSecurityAiProposalId".to_string(),
                    json!(proposal.to_string()),
                )]),
                ..line.clone()
            };
            create_feed_item(&deps.service, ISSUE_FEED, line).await;
        }
        if let Some(store) = store {
            let line = FeedItem {
                record_id: store.to_string(),
                ..line
            };
            create_feed_item(&deps.service, DATA_STORE_FEED, line).await;
        }
    }
    Ok(count)
}
