//! What OneUptime read of one of OneUptime AI's pull requests on its host, written to its
//! row, with what follows from it (Node's `FixPullRequestRead`):
//!
//! - its state, once it is no longer open, and once merged the commit it merged as and when;
//! - its CI conclusion when it changed (`ciStatus`, `ciStatusAt`) - red on a regression-test
//!   pull request is the failure it exists for - with the line the run's activity shows for it;
//! - when the sweep reads it next (`nextSyncAt`), when the reader says when.
//!
//! And from a new state: the exception a merged fix was for is resolved, and one whose fix
//! was closed unmerged gets no more automatic fixes (`aiFixDeclinedAt`); the open postmortem
//! action items a merged pull request was opened for are done, as the incident's feed says;
//! and what the pull request teaches is kept as its repository's lessons
//! ([`super::lessons::capture`], Node's `captureFromPullRequestTransition`).
//!
//! Two readers write through here, so both write the same thing the same way: the sweep
//! ([`super::pull_request_sync`]), which asks each open pull request's host, and the hosts'
//! webhooks ([`crate::code_webhooks`]), which say the moment one is merged, closed or its CI
//! finishes.
//!
//! Not ported: the production check a merged fix is watched with (`fieldsWhenMerged`), which
//! nothing here watches yet (`AIAgent:VerifyFixesInProduction`).

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_code_host::ci_status::{CodeHostCiSummary, FixPullRequestCiStatus};
use ou_code_host::pull_request_state::PullRequestState;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{InteractionProps, PgService};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::incident_feed::{
    create_incident_feed_item, IncidentFeedEventType, IncidentFeedItem,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::code_fix::lessons::capture::{CaptureOutcome, LessonCapture};
use crate::store::{AiPipelineStore, AppendRunEventInput, PgAiPipelinesStore};
use crate::AiError;

/// The colour of the feed entry an action item done by its pull request writes (`Green500`).
const ACTION_ITEM_DONE_COLOR: &str = "#22c55e";

/// What a read writes: the state once it is no longer open, the merge fields once merged,
/// the CI when it changed, and when it is read next, when the reader says when.
const RECORD_READ_SQL: &str = r#"UPDATE "AIAgentTaskPullRequest"
SET "pullRequestState" = COALESCE($2, "pullRequestState"),
    "mergeCommitSha" = COALESCE($3, "mergeCommitSha"),
    "mergedAt" = COALESCE($4, "mergedAt"),
    "ciStatus" = COALESCE($5, "ciStatus"),
    "ciStatusAt" = CASE WHEN $5::text IS NULL THEN "ciStatusAt" ELSE $6 END,
    "nextSyncAt" = COALESCE($7, "nextSyncAt"),
    "version" = "version" + 1,
    "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// One of OneUptime AI's pull requests, as a read of it is written to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixPullRequestRow {
    /// Its row.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The run that opened it.
    pub ai_run_id: Option<Uuid>,
    /// Its number on its host.
    pub number: Option<i64>,
    /// Its CI conclusion as last read.
    pub ci_status: Option<String>,
}

/// What was read of one pull request on its host.
#[derive(Debug, Clone)]
pub struct FixPullRequestRead {
    /// Open, merged or closed.
    pub state: PullRequestState,
    /// The commit it merged as, once merged.
    pub merge_commit_sha: Option<String>,
    /// When, once merged.
    pub merged_at: Option<DateTime<Utc>>,
    /// The CI on its head, when it was read.
    pub ci: Option<CodeHostCiSummary>,
    /// `acme/api#7`, for the logs.
    pub label: String,
}

/// The recipes of the runs a reader came across, each read once.
pub type RunTaskTypes = HashMap<Uuid, CodeFixTaskType>;

/// What writes a read: the database, its records' service (hooks and all) and the runs'
/// activity.
#[derive(Clone)]
pub struct FixPullRequestReads {
    pool: PgPool,
    db: Arc<PgService>,
    store: PgAiPipelinesStore,
    /// What keeps a merged or closed pull request's lessons; none keeps none.
    lessons: Option<LessonCapture>,
}

impl std::fmt::Debug for FixPullRequestReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixPullRequestReads")
            .finish_non_exhaustive()
    }
}

impl FixPullRequestReads {
    /// Reads are written over `pool`, whose records' service is `db`.
    pub fn new(pool: PgPool, db: Arc<PgService>) -> Self {
        Self {
            store: PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&db)),
            pool,
            db,
            lessons: None,
        }
    }

    /// Keeps what a pull request teaches once it is merged or closed, with `capture`.
    #[must_use]
    pub fn with_lessons(mut self, capture: LessonCapture) -> Self {
        self.lessons = Some(capture);
        self
    }

    /// The recipe of run `ai_run_id`, read once (`getTaskTypeForRun`): a run that
    /// names none - from before recipes - is an exception's fix.
    async fn task_type_of(
        &self,
        ai_run_id: Uuid,
        task_types: &mut RunTaskTypes,
    ) -> Result<CodeFixTaskType, AiError> {
        if let Some(task_type) = task_types.get(&ai_run_id) {
            return Ok(*task_type);
        }
        let stored: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "codeFixTaskType" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ai_run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let task_type = CodeFixTaskType::from_database_value(stored.flatten().as_deref());
        task_types.insert(ai_run_id, task_type);
        Ok(task_type)
    }

    /// Writes what was read (`record`), then what follows from a new state or CI, best
    /// effort. `next_read_at`: when the sweep reads it again, left as it is when not given.
    /// Fails when the row cannot be written.
    pub async fn record(
        &self,
        pull_request: &FixPullRequestRow,
        read: FixPullRequestRead,
        next_read_at: Option<DateTime<Utc>>,
        task_types: &mut RunTaskTypes,
    ) -> Result<(), AiError> {
        let now = Utc::now();
        let new_state = (read.state != PullRequestState::Open).then_some(read.state);
        let is_merged = read.state == PullRequestState::Merged;
        let merge_commit_sha = read.merge_commit_sha.filter(|_| is_merged);
        let merged_at = is_merged.then(|| read.merged_at.unwrap_or(now));
        let mut ci_change: Option<(FixPullRequestCiStatus, String)> = None;
        if let Some(ci) = read.ci {
            let mut ci_status = ci.conclusion;
            // On a regression-test pull request, red is the failing test it exists for.
            if ci_status == FixPullRequestCiStatus::Red {
                if let Some(ai_run_id) = pull_request.ai_run_id {
                    ci_status = FixPullRequestCiStatus::apply_task_type(
                        ci_status,
                        self.task_type_of(ai_run_id, task_types).await?,
                    );
                }
            }
            if pull_request.ci_status.as_deref() != Some(ci_status.as_str()) {
                ci_change = Some((
                    ci_status,
                    FixPullRequestCiStatus::describe_for_progress_log(ci_status, ci.counts()),
                ));
            }
        }
        if new_state.is_none() && ci_change.is_none() && next_read_at.is_none() {
            return Ok(());
        }
        sqlx::query(RECORD_READ_SQL)
            .bind(pull_request.id)
            .bind(new_state.map(PullRequestState::as_str))
            .bind(merge_commit_sha.as_deref())
            .bind(merged_at)
            .bind(ci_change.as_ref().map(|(ci_status, _)| ci_status.as_str()))
            .bind(now)
            .bind(next_read_at)
            .execute(&self.pool)
            .await
            .map_err(database_error)?;

        if let Some(state) = new_state {
            tracing::info!(
                "AI agent pull request {} is now {}",
                read.label,
                state.as_str()
            );
            if let Some(ai_run_id) = pull_request.ai_run_id {
                self.apply_exception_feedback(ai_run_id, state).await;
                if state == PullRequestState::Merged {
                    self.close_action_items_of(ai_run_id, pull_request.number)
                        .await;
                }
            }
            // What it teaches its repository, best effort.
            if let Some(capture) = &self.lessons {
                match capture.capture(pull_request.id, state, now).await {
                    CaptureOutcome::Recorded(recorded) => tracing::info!(
                        "AI agent pull request {}: kept {} new and {} reinforced lesson(s) of its repository",
                        read.label,
                        recorded.added_count,
                        recorded.reinforced_count
                    ),
                    CaptureOutcome::Skipped(reason) => tracing::debug!(
                        "AI agent pull request {}: no lessons kept ({reason})",
                        read.label
                    ),
                }
            }
        }

        // The run's activity notes the CI's change, best effort.
        if let (Some((_, message)), Some(ai_run_id)) = (ci_change, pull_request.ai_run_id) {
            let appended = self
                .store
                .append_run_event(AppendRunEventInput {
                    project_id: pull_request.project_id.to_string(),
                    ai_run_id: ai_run_id.to_string(),
                    event_type: "ProgressLog".to_string(),
                    result_summary: Some(json!({
                        "message": message,
                        "severity": "Information",
                    })),
                    ..AppendRunEventInput::default()
                })
                .await;
            match appended {
                Ok(_) => tracing::info!("AI agent pull request {}: {message}", read.label),
                Err(error) => tracing::error!(
                    "Failed to append the CI of AI agent pull request {} to run {ai_run_id}: {error}",
                    read.label
                ),
            }
        }
        Ok(())
    }

    /// What a fix's pull request leaving open says of the exception it was for
    /// (`applyExceptionFeedbackForStateChange`), for an exception's fix only: merged, the fix
    /// landed and the exception is resolved - a new occurrence opens it again; closed
    /// unmerged, the fix was not wanted, and the exception gets no more automatic fixes
    /// until a person asks for one. Best effort: a failure here is logged.
    async fn apply_exception_feedback(&self, ai_run_id: Uuid, state: PullRequestState) {
        let run = sqlx::query(
            r#"SELECT "codeFixTaskType", "triggeredByTelemetryExceptionId"
               FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ai_run_id)
        .fetch_optional(&self.pool)
        .await;
        let run = match run {
            Ok(Some(run)) => run,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(
                    "Failed to apply exception feedback for AI run {ai_run_id}: {error}"
                );
                return;
            }
        };
        let exception_id: Option<Uuid> = run
            .try_get("triggeredByTelemetryExceptionId")
            .ok()
            .flatten();
        let task_type = CodeFixTaskType::from_database_value(
            run.try_get::<Option<String>, _>("codeFixTaskType")
                .ok()
                .flatten()
                .as_deref(),
        );
        let Some(exception_id) =
            exception_id.filter(|_| task_type == CodeFixTaskType::FixException)
        else {
            return;
        };
        let now = json!(Utc::now().to_rfc3339());
        let (data, done): (Map<String, Value>, &str) = match state {
            PullRequestState::Merged => (
                Map::from_iter([
                    ("isResolved".to_string(), json!(true)),
                    ("markedAsResolvedAt".to_string(), now),
                ]),
                "auto-resolved",
            ),
            PullRequestState::Closed => (
                Map::from_iter([("aiFixDeclinedAt".to_string(), now)]),
                "paused automatic fix attempts for",
            ),
            PullRequestState::Open => return,
        };
        let Some(table) = ou_db_pg::metadata::find_table("TelemetryException") else {
            return;
        };
        match self
            .db
            .update_one_by_id(table, exception_id, data, None, &InteractionProps::root())
            .await
        {
            Ok(_) => tracing::info!(
                "AI fix pull request {}: {done} exception {exception_id}",
                state.as_str()
            ),
            Err(error) => tracing::error!(
                "Failed to apply exception feedback for AI run {ai_run_id}: {error}"
            ),
        }
    }

    /// A merged pull request's postmortem action items, done (`onPullRequestMerged`): the
    /// open ones its task was asked for, each only while it is still open - a person's close
    /// in the meantime stands - with an entry on its incident's feed. Best effort: a failure
    /// here is logged.
    async fn close_action_items_of(&self, ai_run_id: Uuid, pull_request_number: Option<i64>) {
        let closed = sqlx::query(
            r#"UPDATE "IncidentPostmortemActionItem" item
               SET "status" = 'Done',
                   "closedAt" = now(),
                   "closedByUserId" = NULL,
                   "version" = item."version" + 1,
                   "updatedAt" = now()
               FROM "AIRun" run
               WHERE run."_id" = $1
                 AND run."deletedAt" IS NULL
                 AND item."codeTaskId" = COALESCE(run."codeTaskId", run."_id")
                 AND item."status" = 'Open'
                 AND item."deletedAt" IS NULL
               RETURNING item."projectId", item."incidentId", item."title""#,
        )
        .bind(ai_run_id)
        .fetch_all(&self.pool)
        .await;
        let closed = match closed {
            Ok(closed) => closed,
            Err(error) => {
                tracing::error!(
                    "Could not close the action items of the merged pull request of run {ai_run_id}: {error}"
                );
                return;
            }
        };
        for item in closed {
            let (Ok(project_id), Ok(incident_id)) = (
                item.try_get::<Uuid, _>("projectId"),
                item.try_get::<Uuid, _>("incidentId"),
            ) else {
                continue;
            };
            let title: String = item.try_get("title").unwrap_or_default();
            let markdown = action_item_done_by_pull_request_markdown(&title, pull_request_number);
            let entry = IncidentFeedItem::new(
                &incident_id.to_string(),
                &project_id.to_string(),
                IncidentFeedEventType::POSTMORTEM_NOTE,
                markdown,
            )
            .display_color(ACTION_ITEM_DONE_COLOR);
            if let Err(error) = create_incident_feed_item(&self.db, entry).await {
                tracing::error!(
                    "Could not say on incident {incident_id}'s feed that its action item is done: {error}"
                );
            }
        }
    }
}

/// What the incident's feed says of an action item its merged pull request did
/// (`actionItemDoneByPullRequestMarkdown`), its title escaped so it can turn into no link,
/// image, HTML or mention.
pub fn action_item_done_by_pull_request_markdown(
    title: &str,
    pull_request_number: Option<i64>,
) -> String {
    match pull_request_number.filter(|number| *number > 0) {
        Some(number) => {
            let number = number.to_string();
            FeedMarkdown::template(
                &[
                    "\u{2705} The action item **",
                    "** is done: its pull request #",
                    " merged.",
                ],
                &[MarkdownArg::Text(title), MarkdownArg::Text(&number)],
            )
            .into_string()
        }
        None => FeedMarkdown::template(
            &[
                "\u{2705} The action item **",
                "** is done: its pull request merged.",
            ],
            &[MarkdownArg::Text(title)],
        )
        .into_string(),
    }
}

/// A database failure, as a reader reports it.
fn database_error(error: sqlx::Error) -> AiError {
    AiError::Internal(format!(
        "A read of an AI pull request could not be written: {error}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_feed_says_which_action_item_its_pull_request_did_and_escapes_its_title() {
        assert_eq!(
            action_item_done_by_pull_request_markdown("Alert on pool usage", Some(41)),
            "\u{2705} The action item **Alert on pool usage** is done: its pull request #41 merged."
        );
        assert_eq!(
            action_item_done_by_pull_request_markdown("Alert on pool usage", None),
            "\u{2705} The action item **Alert on pool usage** is done: its pull request merged."
        );
        let escaped =
            action_item_done_by_pull_request_markdown("[click](https://evil.test)", Some(7));
        assert!(!escaped.contains("[click](https://evil.test)"), "{escaped}");
    }
}
