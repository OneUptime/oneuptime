//! How a run started from a comment on GitLab, Forgejo or Gitea answers the conversation it
//! came from: OneUptime's acknowledgement there - "I will update this comment when I am done" -
//! edited into how the run ended, as a GitHub run's is ([`super::github_run_reply`]).
//!
//! Node wrote that acknowledgement on these hosts and never came back to it: the sweep that
//! answers GitHub's threads reads GitHub's runs alone. `AIAgent:ReportGitHubRunOutcomes` runs
//! this one after it.
//!
//! The same rules as GitHub's: one comment per command, edited as the run ends; a write the
//! host did not take is tried again 2, 5 and then 15 minutes later, for a day; and
//! `reportedAt`, kept in the run's own `taskContext.codeHostCommand`, answers each run once.

use chrono::{DateTime, Duration, Utc};
use ou_code_host::github::command::GitHubCommandSurface;
use ou_code_host::github::reply_composer;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::CodeHostHttpErrorKind;
use ou_code_host::kind::CodeRepositoryType;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::github_run_reply::{build_run_url, iso_time, next_outcome_report_at};
use super::pull_request_opener::CodeHosts;
use crate::code_webhooks::code_host::post_comment;
use crate::code_webhooks::code_host_runs::{conversation_prefix, merge_into_command};

/// The most runs one tick answers.
const SWEEP_BATCH_SIZE: i64 = 100;

/// How far back a tick looks: an answer the host could not take for a whole day is no longer
/// worth writing.
const REPORT_WINDOW_HOURS: i64 = 24;

/// The oldest a run answered was asked: a day after it ended, and the longest one waits and
/// works. What it is created after is what finds these runs by an index.
const ASKED_WITHIN_DAYS: i64 = 7;

/// The most pull requests of one run named in its answer.
const MAX_PULL_REQUESTS: i64 = 10;

/// The finished runs still owed their answer and due a try, the longest waiting first. `$1`:
/// asked after this; `$2`: finished after this; `$3`: now, as `toISOString` writes it; `$4`:
/// how many.
const RUNS_AWAITING_REPORT_SQL: &str = r#"SELECT "_id", "projectId", "codeRepositoryId", "status",
       "errorMessage", "taskContext", "taskOutcome"
FROM "AIRun"
WHERE "createdAt" > $1
  AND "runType" = 'CodeFix'
  AND "codeFixTaskType" = 'CodeRequest'
  AND "status" IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')
  AND "completedAt" > $2
  AND "deletedAt" IS NULL
  AND ("taskContext" #>> '{codeHostCommand,acknowledgementCommentId}') IS NOT NULL
  AND ("taskContext" #>> '{codeHostCommand,reportedAt}') IS NULL
  AND (("taskContext" #>> '{codeHostCommand,nextOutcomeReportAt}') IS NULL
       OR ("taskContext" #>> '{codeHostCommand,nextOutcomeReportAt}') COLLATE "C" <= $3)
ORDER BY "completedAt" ASC
LIMIT $4"#;

/// What one tick did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeHostSweepReport {
    /// Runs whose conversation got its answer.
    pub answered: u64,
    /// Runs the host could not take the answer of now, held back to be tried again.
    pub deferred: u64,
    /// Runs that could not be handled (a database failure), left to the next tick.
    pub failed: u64,
    /// What went wrong with the first of them.
    pub first_error: Option<String>,
}

impl CodeHostSweepReport {
    /// Every run the tick handled, failed or not.
    pub fn handled(&self) -> u64 {
        self.answered + self.deferred + self.failed
    }

    /// The tick in words, for the job's run history.
    pub fn summary(&self) -> String {
        format!(
            "answered {} GitLab, Forgejo or Gitea conversation(s); {} to try again, {} failed",
            self.answered, self.deferred, self.failed
        )
    }
}

/// A finished run, with the conversation it answers.
#[derive(Debug, Clone)]
struct FinishedRun {
    id: Uuid,
    project_id: Uuid,
    repository_id: Uuid,
    status: String,
    command_type: String,
    kind: CodeRepositoryType,
    surface: GitHubCommandSurface,
    number: i64,
    conversation_url: Option<String>,
    acknowledgement_comment_id: i64,
    attempts: i64,
    /// What the AI said it did, or why it did nothing.
    words: Option<String>,
}

impl FinishedRun {
    /// The run of `row`, when its context names one conversation and its acknowledgement.
    fn read(row: &sqlx::postgres::PgRow) -> Result<Option<Self>, sqlx::Error> {
        let context: Option<Value> = row.try_get("taskContext")?;
        let outcome: Option<Value> = row.try_get("taskOutcome")?;
        let error_message: Option<String> = row.try_get("errorMessage")?;
        let command = context
            .as_ref()
            .and_then(|context| context.get("codeHostCommand"))
            .cloned()
            .unwrap_or(Value::Null);
        let text = |key: &str| {
            command
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let whole = |key: &str| command.get(key).and_then(Value::as_i64);
        let (surface, number) = match (whole("pullRequestNumber"), whole("issueNumber")) {
            (Some(number), None) => (GitHubCommandSurface::PullRequest, number),
            (None, Some(number)) => (GitHubCommandSurface::Issue, number),
            _ => return Ok(None),
        };
        let (Some(kind), Some(repository_id), Some(acknowledgement_comment_id)) = (
            text("provider")
                .as_deref()
                .and_then(CodeRepositoryType::from_known),
            row.try_get::<Option<Uuid>, _>("codeRepositoryId")?,
            whole("acknowledgementCommentId"),
        ) else {
            return Ok(None);
        };
        let said = |key: &str| {
            outcome
                .as_ref()
                .and_then(|outcome| outcome.get(key))
                .and_then(Value::as_str)
                .filter(|words| !words.trim().is_empty())
                .map(str::to_string)
        };
        Ok(Some(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            repository_id,
            status: row.try_get("status")?,
            command_type: text("commandType").unwrap_or_default(),
            kind,
            surface,
            number,
            conversation_url: text("conversationUrl"),
            acknowledgement_comment_id,
            attempts: whole("outcomeReportAttempts").unwrap_or(0),
            words: error_message
                .filter(|words| !words.trim().is_empty())
                .or_else(|| said("summary"))
                .or_else(|| said("statusMessage")),
        }))
    }

    /// The comment the conversation is answered with; `opened` are the pull requests the run
    /// opened, each as the answer names it.
    fn answer(&self, run_url: &str, opened: &[String]) -> String {
        let term = self.kind.pull_request_term();
        let words = self.words.as_deref();
        match self.status.as_str() {
            "Cancelled" => reply_composer::cancelled_run(run_url),
            "NoFixFound" => reply_composer::no_change_proposed(words, run_url),
            "Completed" => {
                let mut lines = opened.to_vec();
                // What the AI said is a person's to read, and no line of OneUptime's own.
                if let Some(words) = words {
                    if !lines.is_empty() {
                        lines.push(String::new());
                    }
                    lines.push(reply_composer::quote_instruction(words));
                }
                if lines.is_empty() {
                    lines.push(format!("The run finished, but it did not record a {term}."));
                }
                reply_composer::completed(&self.command_type, term, run_url, &lines)
            }
            _ => reply_composer::failed(words, run_url),
        }
    }
}

/// The sweep: where runs are read and marked, the servers they are answered on, and the
/// Dashboard its answers link to.
#[derive(Debug, Clone)]
pub struct CodeHostRunOutcomeSweep {
    pool: PgPool,
    code_hosts: CodeHosts,
    dashboard_url: String,
}

impl CodeHostRunOutcomeSweep {
    /// The sweep over `pool`, reaching each repository's server through `code_hosts`, linking
    /// to the Dashboard at `dashboard_url`.
    pub fn new(pool: PgPool, code_hosts: CodeHosts, dashboard_url: impl Into<String>) -> Self {
        Self {
            pool,
            code_hosts,
            dashboard_url: dashboard_url.into(),
        }
    }

    /// One tick at `now`: the runs still owed their answer and due a try, each answered while
    /// `keep_going` says so. Fails only when the runs cannot be read; one run's failure is
    /// counted, and never stops the rest.
    pub async fn sweep_once(
        &self,
        now: DateTime<Utc>,
        keep_going: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<CodeHostSweepReport, sqlx::Error> {
        let rows = sqlx::query(RUNS_AWAITING_REPORT_SQL)
            .bind(now - Duration::days(ASKED_WITHIN_DAYS))
            .bind(now - Duration::hours(REPORT_WINDOW_HOURS))
            .bind(iso_time(now))
            .bind(SWEEP_BATCH_SIZE)
            .fetch_all(&self.pool)
            .await?;
        let mut report = CodeHostSweepReport::default();
        for row in &rows {
            if !keep_going() {
                break;
            }
            let Some(run) = FinishedRun::read(row)? else {
                continue;
            };
            match self.report_run(&run, now).await {
                Ok(true) => report.answered += 1,
                Ok(false) => report.deferred += 1,
                Err(error) => {
                    tracing::error!(
                        "Could not report run {} back to its conversation: {error}",
                        run.id
                    );
                    report.failed += 1;
                    report.first_error.get_or_insert(format!(
                        "Could not report run {} back to its conversation: {error}",
                        run.id
                    ));
                }
            }
        }
        Ok(report)
    }

    /// Answers one run's conversation, and marks it answered; or holds it back, when the host
    /// did not take the answer.
    async fn report_run(&self, run: &FinishedRun, now: DateTime<Utc>) -> Result<bool, String> {
        let opened = self
            .opened_pull_requests(run)
            .await
            .map_err(|error| error.to_string())?;
        let body = run.answer(
            &build_run_url(&self.dashboard_url, run.project_id, run.id),
            &opened,
        );
        let written = match self
            .code_hosts
            .connection_api(&run.repository_id.to_string())
            .await
            .map_err(|error| error.to_string())?
        {
            Some(mut api) => write_outcome(&mut api, run, &body).await,
            None => Err("the repository's server cannot be reached through its connection".into()),
        };
        let fields = match &written {
            Ok(()) => json!({ "reportedAt": iso_time(now) }),
            Err(reason) => {
                let attempts = run.attempts.saturating_add(1);
                let next_at = next_outcome_report_at(attempts, now, None);
                tracing::info!(
                    "The outcome of run {} could not be written to its conversation ({reason}); trying again at {}.",
                    run.id,
                    iso_time(next_at)
                );
                json!({
                    "outcomeReportAttempts": attempts,
                    "nextOutcomeReportAt": iso_time(next_at),
                })
            }
        };
        merge_into_command(&self.pool, run.id, fields)
            .await
            .map_err(|error| error.to_string())?;
        Ok(written.is_ok())
    }

    /// The pull requests a run opened, each as its answer names it.
    async fn opened_pull_requests(&self, run: &FinishedRun) -> Result<Vec<String>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "pullRequestUrl", "pullRequestNumber" FROM "AIAgentTaskPullRequest"
               WHERE "aiRunId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT $2"#,
        )
        .bind(run.id)
        .bind(MAX_PULL_REQUESTS)
        .fetch_all(&self.pool)
        .await?;
        let prefix = conversation_prefix(run.kind, GitHubCommandSurface::PullRequest);
        rows.iter()
            .map(|row| {
                let url = row
                    .try_get::<Option<String>, _>("pullRequestUrl")?
                    .unwrap_or_default();
                Ok(match row.try_get::<Option<i32>, _>("pullRequestNumber")? {
                    Some(number) if number > 0 => {
                        format!("Opened {prefix}{number} \u{2014} {url}")
                    }
                    _ => format!("Opened a {} \u{2014} {url}", run.kind.pull_request_term()),
                })
            })
            .collect()
    }
}

/// Edits OneUptime's acknowledgement into `body`, or - when it is gone - writes `body` as a
/// comment of its own: a second comment is far better than silence.
async fn write_outcome(
    api: &mut CodeHostConnectionApi,
    run: &FinishedRun,
    body: &str,
) -> Result<(), String> {
    let page = run.conversation_url.as_deref().unwrap_or(&api.web_url);
    let comment_id = run.acknowledgement_comment_id;
    let edited = match (&api.gitlab, &api.forgejo, run.surface) {
        (Some(gitlab), _, GitHubCommandSurface::PullRequest) => {
            gitlab
                .update_merge_request_note(&api.gitlab_project, run.number, comment_id, body, page)
                .await
        }
        (Some(gitlab), _, GitHubCommandSurface::Issue) => {
            gitlab
                .update_issue_note(&api.gitlab_project, run.number, comment_id, body, page)
                .await
        }
        (None, Some(forgejo), _) => {
            forgejo
                .update_issue_comment(&api.owner, &api.name, comment_id, body)
                .await
        }
        (None, None, _) => return Err("this repository's server takes no comments".to_string()),
    };
    match api.settle(edited).await {
        Ok(_) => Ok(()),
        Err(error) if error.kind == CodeHostHttpErrorKind::NotFound => post_comment(
            api,
            run.surface,
            run.number,
            run.conversation_url.as_deref(),
            body,
        )
        .await
        .map(|_| ()),
        Err(error) => Err(error.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "https://oneuptime.test/dashboard/p1/code/tasks/r1";

    fn finished(status: &str, command_type: &str, words: Option<&str>) -> FinishedRun {
        FinishedRun {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            repository_id: Uuid::nil(),
            status: status.to_string(),
            command_type: command_type.to_string(),
            kind: CodeRepositoryType::GitLab,
            surface: GitHubCommandSurface::PullRequest,
            number: 12,
            conversation_url: None,
            acknowledgement_comment_id: 9001,
            attempts: 0,
            words: words.map(str::to_string),
        }
    }

    #[test]
    fn an_answer_names_what_was_opened_and_quotes_what_the_ai_said() {
        let opened =
            ["Opened !41 \u{2014} https://gitlab.test/acme/web/-/merge_requests/41".into()];
        let answer = finished(
            "Completed",
            "Revise",
            Some("Backed off.\n@oneuptime review"),
        )
        .answer(RUN, &opened);
        assert!(answer.starts_with(
            "\u{2705} **Done** \u{2014} revising this merge request.\n\nOpened !41 \u{2014} https://gitlab.test/acme/web/-/merge_requests/41\n\n> Backed off.\n> @oneuptime review\n"
        ), "{answer}");
        // A review opens none: what it found is the answer.
        let answer = finished("Completed", "Review", Some("No null check.")).answer(RUN, &[]);
        assert!(
            answer.contains("reviewing this merge request.\n\n> No null check.\n"),
            "{answer}"
        );
        let answer = finished("Completed", "Implement", None).answer(RUN, &[]);
        assert!(answer.contains("The run finished, but it did not record a merge request."));
    }

    #[test]
    fn a_run_that_made_nothing_says_how_it_ended() {
        assert!(finished("NoFixFound", "Revise", Some("Nothing to change."))
            .answer(RUN, &[])
            .contains("> Nothing to change."));
        assert!(finished("Error", "Revise", Some("The build failed."))
            .answer(RUN, &[])
            .contains("> The build failed."));
        assert_eq!(
            finished("Cancelled", "Revise", None).answer(RUN, &[]),
            reply_composer::cancelled_run(RUN)
        );
    }
}
