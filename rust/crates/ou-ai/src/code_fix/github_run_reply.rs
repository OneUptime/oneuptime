//! How a run started from GitHub answers the thread it came from (Node's `GitHubRunReply`):
//! the finished runs still owed their answer, the answer itself, and the marks that keep a
//! run from being answered twice.
//!
//! One command gets one comment from the App: the acknowledgement, edited as the run
//! finishes, or, when there is none, the outcome posted once. The outcome is delivered by
//! a sweep ([`super::github_run_outcome_sweep`]) rather than by whatever finished the run:
//! a run ends in many places - the Runner reporting in, the sweeps of stale and orphaned
//! runs, a cancel - and a reply from only some of them leaves "on it" for ever exactly where
//! something went wrong. `reportedToGitHubAt`, kept in the run's own `taskContext.github`,
//! makes the sweep idempotent.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::github::app::replies::{GitHubCommentKind, GitHubReaction, ReplyError};
use ou_code_host::github::app::GitHubApp;
use ou_code_host::github::reply_composer::{self, PULL_REQUEST};
use ou_code_host::github::write_failure::judge;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::github_review::{CiRepairTaskContext, GitHubTaskContext};

/// The finished GitHub runs still owed their answer and due a try, the longest waiting
/// first (`findRunsAwaitingReport`). Its conditions hold, word for word, those of the
/// partial index of exactly these runs (`IDX_9fbe9136e250ffab4db732267b`, Node's
/// `AddGitHubRunsAwaitingReportIndex`): PostgreSQL reads a partial index only for a query
/// whose conditions include the index's own. So once every run is answered, a tick reads
/// nothing, however many runs the day had.
///
/// `$1`: finished after this; `$2`: now, as `toISOString` writes it - such times compared
/// byte by byte (`COLLATE "C"`) sort as the times do, and a value that is no time still
/// compares where a cast would fail the whole read; `$3`: how many.
pub const RUNS_AWAITING_REPORT_SQL: &str = r#"SELECT "_id", "projectId", "status", "errorMessage", "taskContext"
FROM "AIRun"
WHERE "deletedAt" IS NULL
  AND "runType" = 'CodeFix'
  AND "codeFixTaskType" IN ('GitHubIssueFix', 'GitHubPullRequestRevision', 'GitHubPullRequestReview')
  AND "status" IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')
  AND "completedAt" > $1
  AND (("taskContext" -> 'github') IS NOT NULL AND ("taskContext" #>> '{github,reportedToGitHubAt}') IS NULL)
  AND (("taskContext" #>> '{github,nextOutcomeReportAt}') IS NULL OR ("taskContext" #>> '{github,nextOutcomeReportAt}') COLLATE "C" <= $2)
ORDER BY "completedAt" ASC
LIMIT $3"#;

/// How long the sweep waits to try a run's outcome again, by how many times GitHub could
/// not take it (`OUTCOME_RETRY_DELAYS_IN_MINUTES`): 2 minutes, then 5, then 15 each time.
/// Two and not one, so a tick's failures sit out the next tick and a run that finished
/// after them gets the batch; fifteen at most, so an answer lands within a quarter of an
/// hour of GitHub being back.
pub const OUTCOME_RETRY_DELAYS_IN_MINUTES: [i64; 3] = [2, 5, 15];

/// A run opens one pull request: only so many reported addresses are read, so a worker
/// that sends more cannot grow the time spent checking them (`MAX_OPENED_PULL_REQUESTS`).
const MAX_OPENED_PULL_REQUESTS: usize = 10;

/// The most pull requests of one run read for its answer (`LIMIT_MAX`).
const MAX_RECORDED_PULL_REQUESTS: i64 = 10_000;

/// A time as JavaScript's `toISOString` writes it, which is how the times in a run's
/// `taskContext` are kept and compared.
pub fn iso_time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A finished GitHub run, as the sweep reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct FinishedGitHubRun {
    /// The run.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// How it ended: `Completed`, `NoFixFound`, `Error`, `Cancelled` or `Stale`.
    pub status: String,
    /// Why it did not finish, or why it found nothing, in the run's own words.
    pub error_message: Option<String>,
    /// Its `taskContext`, `github` in it.
    pub task_context: Option<Value>,
}

/// The finished GitHub runs still owed their answer ([`RUNS_AWAITING_REPORT_SQL`]): finished
/// after `since`, marked neither reported nor unreportable, and due a try at `now`.
pub async fn find_runs_awaiting_report(
    pool: &PgPool,
    since: DateTime<Utc>,
    limit: i64,
    now: DateTime<Utc>,
) -> Result<Vec<FinishedGitHubRun>, sqlx::Error> {
    let rows = sqlx::query(RUNS_AWAITING_REPORT_SQL)
        .bind(since)
        .bind(iso_time(now))
        .bind(limit)
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(FinishedGitHubRun {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                status: row.try_get("status")?,
                error_message: row.try_get("errorMessage")?,
                task_context: row.try_get("taskContext")?,
            })
        })
        .collect()
}

/// Whether `value` reads as true to JavaScript.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// A positive whole number a run keeps, such as a comment's id.
fn positive_id(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|id| *id > 0)
}

/// What a run's answer is written with: its conversation, and what the App keeps of it.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplyContext {
    /// The conversation the run was started from.
    pub github: GitHubTaskContext,
    /// The comment that asked for the run, which the outcome's reaction goes on.
    pub trigger_comment_id: Option<i64>,
    /// What kind of comment that is.
    pub trigger_comment_kind: GitHubCommentKind,
    /// The App's acknowledgement, edited into the outcome.
    pub acknowledgement_comment_id: Option<i64>,
    /// The pull requests the worker said the run opened, as it sent them (untrusted).
    pub opened_pull_request_urls: Option<Value>,
    /// How many times GitHub could not take the outcome.
    pub outcome_report_attempts: i64,
}

impl ReplyContext {
    /// The issue or pull request the answer goes on (`getGitHubConversationNumber`):
    /// GitHub numbers both in one sequence, and addresses both as `/issues/{n}`.
    pub fn conversation_number(&self) -> i64 {
        self.github
            .pull_request_number
            .or(self.github.issue_number)
            .unwrap_or_default()
    }
}

/// Whether a run's GitHub conversation is usable (`hasReportableContext`): it names its
/// repository, and one issue or pull request.
pub fn has_reportable_context(run: &FinishedGitHubRun) -> bool {
    GitHubTaskContext::read(run.task_context.as_ref()).is_some()
}

/// The conversation of a run still waiting to hear how it went (`needsOutcomeReport`):
/// none when it is unusable, or already answered.
pub fn needs_outcome_report(run: &FinishedGitHubRun) -> Option<ReplyContext> {
    let github = GitHubTaskContext::read(run.task_context.as_ref())?;
    let stored = run.task_context.as_ref()?.get("github")?;
    if is_truthy(stored.get("reportedToGitHubAt")) {
        return None;
    }
    Some(ReplyContext {
        github,
        trigger_comment_id: positive_id(stored.get("triggerCommentId")),
        trigger_comment_kind: GitHubCommentKind::from_stored(
            stored.get("triggerCommentKind").and_then(Value::as_str),
        ),
        acknowledgement_comment_id: positive_id(stored.get("acknowledgementCommentId")),
        opened_pull_request_urls: stored.get("openedPullRequestUrls").cloned(),
        outcome_report_attempts: stored
            .get("outcomeReportAttempts")
            .and_then(Value::as_i64)
            .unwrap_or(0),
    })
}

/// Writes `fields` into the run's `taskContext.github`, keeping everything else in it and
/// beside it. A `github` that is no object (a malformed context the sweep marks) is
/// replaced, so the mark it is given can be read back.
const MERGE_INTO_GITHUB_SQL: &str = r#"UPDATE "AIRun"
SET "taskContext" = jsonb_set(
        COALESCE("taskContext", '{}'::jsonb),
        '{github}',
        (CASE WHEN jsonb_typeof("taskContext" -> 'github') = 'object'
              THEN "taskContext" -> 'github'
              ELSE '{}'::jsonb END) || $2::jsonb
    ),
    "version" = "version" + 1,
    "updatedAt" = now()
WHERE "_id" = $1"#;

async fn merge_into_github(pool: &PgPool, run_id: Uuid, fields: Value) -> Result<(), sqlx::Error> {
    sqlx::query(MERGE_INTO_GITHUB_SQL)
        .bind(run_id)
        .bind(fields)
        .execute(pool)
        .await?;
    Ok(())
}

/// Marks a run's thread answered (`markReported`): the next sweep does not read it again.
pub async fn mark_reported(pool: &PgPool, run_id: Uuid) -> Result<(), sqlx::Error> {
    merge_into_github(
        pool,
        run_id,
        serde_json::json!({ "reportedToGitHubAt": iso_time(Utc::now()) }),
    )
    .await
}

/// Marks a run whose thread cannot be answered (`markUnreportable`): its context unusable,
/// or its outcome refused by GitHub for good. The same mark as an answered run, the one way
/// to say "considered, cannot be reported", so the sweep stops reading it.
pub async fn mark_unreportable(pool: &PgPool, run_id: Uuid) -> Result<(), sqlx::Error> {
    mark_reported(pool, run_id).await
}

/// When the sweep next tries an outcome GitHub could not take for the `attempts`th time
/// (`getNextOutcomeReportAt`): that attempt's delay after `now`, or the time GitHub asked
/// for, whichever is later.
pub fn next_outcome_report_at(
    attempts: i64,
    now: DateTime<Utc>,
    retry_not_before: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    let steps = OUTCOME_RETRY_DELAYS_IN_MINUTES.len();
    let step = usize::try_from(attempts.max(1)).unwrap_or(steps).min(steps) - 1;
    let delay = OUTCOME_RETRY_DELAYS_IN_MINUTES
        .get(step)
        .copied()
        .unwrap_or(15);
    let next = now + Duration::minutes(delay);
    match retry_not_before {
        Some(asked) if asked > next => asked,
        _ => next,
    }
}

/// Holds a run's outcome back after GitHub could not take it (`deferReport`): one more
/// attempt counted, and the next try at [`next_outcome_report_at`], which the sweep's read
/// waits for. Answers that time.
pub async fn defer_report(
    pool: &PgPool,
    run_id: Uuid,
    context: &ReplyContext,
    now: DateTime<Utc>,
    retry_not_before: Option<DateTime<Utc>>,
) -> Result<DateTime<Utc>, sqlx::Error> {
    let attempts = context.outcome_report_attempts.saturating_add(1);
    let next_at = next_outcome_report_at(attempts, now, retry_not_before);
    merge_into_github(
        pool,
        run_id,
        serde_json::json!({
            "outcomeReportAttempts": attempts,
            "nextOutcomeReportAt": iso_time(next_at),
        }),
    )
    .await?;
    Ok(next_at)
}

/// The run's conversation in Code (`buildRunUrl`), under the Dashboard at `dashboard_url`.
pub fn build_run_url(dashboard_url: &str, project_id: Uuid, run_id: Uuid) -> String {
    format!(
        "{}/{project_id}/code/tasks/{run_id}",
        dashboard_url.trim_end_matches('/')
    )
}

/// A pull request the worker reported opening, once checked (`OpenedPullRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedPullRequest {
    /// Its number.
    pub pull_request_number: i64,
    /// Its address, as reported.
    pub pull_request_url: String,
}

/// An owner's or repository's name GitHub allows: 1 to 100 letters, digits, `.`, `_` and
/// `-`, none of which means anything to markdown or the command parser.
fn is_github_name(name: &str) -> bool {
    (1..=100).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// The owner, repository and number of `https://github.com/{owner}/{repo}/pull/{n}` and
/// nothing more (`OPENED_PULL_REQUEST_URL`).
fn read_pull_request_url(url: &str) -> Option<(&str, &str, i64)> {
    let path = url.strip_prefix("https://github.com/")?;
    let mut parts = path.split('/');
    let (owner, repository, pull, number) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some()
        || pull != "pull"
        || !is_github_name(owner)
        || !is_github_name(repository)
    {
        return None;
    }
    let well_formed = (1..=10).contains(&number.len())
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && !number.starts_with('0');
    if !well_formed {
        return None;
    }
    Some((owner, repository, number.parse().ok()?))
}

/// The pull requests a worker reported opening, kept only where each is plainly a pull
/// request of the run's own repository (`readOpenedPullRequests`). They arrived as strings
/// and become lines written into the comment as they are, so a value that is not exactly
/// `https://github.com/{organization}/{repository}/pull/{number}` of this repository (names
/// compared without case, as GitHub compares them) is dropped, not escaped. Each is kept
/// once, in the order reported.
pub fn read_opened_pull_requests(
    pull_request_urls: Option<&Value>,
    github: &GitHubTaskContext,
) -> Vec<OpenedPullRequest> {
    let Some(urls) = pull_request_urls.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut opened: Vec<OpenedPullRequest> = Vec::new();
    for url in urls.iter().take(MAX_OPENED_PULL_REQUESTS) {
        let Some(url) = url.as_str() else {
            continue;
        };
        let Some((owner, repository, number)) = read_pull_request_url(url) else {
            continue;
        };
        if !owner.eq_ignore_ascii_case(&github.organization_name)
            || !repository.eq_ignore_ascii_case(&github.repository_name)
        {
            continue;
        }
        if !opened.iter().any(|pr| pr.pull_request_number == number) {
            opened.push(OpenedPullRequest {
                pull_request_number: number,
                pull_request_url: url.to_string(),
            });
        }
    }
    opened
}

/// A run's context with the pull requests its worker says it opened in its thread's
/// repository (`withOpenedPullRequestUrls`): none when it came from no GitHub thread, or
/// none of them is there. They go on the run with the status that ends it, as the sweep
/// answers the thread as soon as it is terminal.
pub fn with_opened_pull_request_urls(
    task_context: Option<&Value>,
    pull_request_urls: &Value,
) -> Option<Value> {
    let github = GitHubTaskContext::read(task_context)?;
    let urls: Vec<String> = read_opened_pull_requests(Some(pull_request_urls), &github)
        .into_iter()
        .map(|opened| opened.pull_request_url)
        .collect();
    if urls.is_empty() {
        return None;
    }
    let mut context = task_context?.clone();
    context
        .get_mut("github")?
        .as_object_mut()?
        .insert("openedPullRequestUrls".to_string(), serde_json::json!(urls));
    Some(context)
}

/// One opened pull request, as the answer names it (`describeOpenedPullRequest`).
pub fn describe_opened_pull_request(number: Option<i64>, url: &str) -> String {
    match number.filter(|number| *number != 0) {
        Some(number) => format!("Opened #{number} — {url}"),
        None => format!("Opened a pull request — {url}"),
    }
}

/// What the run made, in the reader's terms (`buildResultLines`). A revision and a review
/// link no pull request: the revision went to the pull request the thread is on, and the
/// review is in it.
pub async fn build_result_lines(
    pool: &PgPool,
    run: &FinishedGitHubRun,
    context: &ReplyContext,
) -> Result<Vec<String>, sqlx::Error> {
    match context.github.command_type.as_str() {
        "Revise" => {
            if let Some(repair) = CiRepairTaskContext::read(run.task_context.as_ref()) {
                return Ok(vec![format!(
                    "I pushed an automated CI repair commit (attempt {} of {}) to this pull request's branch to fix failing CI checks.",
                    repair.attempt_number, repair.max_attempts
                )]);
            }
            return Ok(vec![
                "I pushed my changes to this pull request's branch. Please re-review the new commits."
                    .to_string(),
            ]);
        }
        "Review" => return Ok(vec!["My review is posted on this pull request.".to_string()]),
        _ => {}
    }
    let recorded = sqlx::query(
        r#"SELECT "pullRequestUrl", "pullRequestNumber"
           FROM "AIAgentTaskPullRequest"
           WHERE "aiRunId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(run.id)
    .bind(MAX_RECORDED_PULL_REQUESTS)
    .fetch_all(pool)
    .await?;
    if recorded.is_empty() {
        // Recording a pull request can fail after GitHub opened it, and the run still ends
        // Completed: the worker then reports what it opened, linked here rather than denied
        // while the thread can already see it.
        let opened =
            read_opened_pull_requests(context.opened_pull_request_urls.as_ref(), &context.github);
        if opened.is_empty() {
            return Ok(vec![
                "The run finished, but it did not record a pull request.".to_string(),
            ]);
        }
        return Ok(opened
            .iter()
            .map(|pr| {
                describe_opened_pull_request(Some(pr.pull_request_number), &pr.pull_request_url)
            })
            .collect());
    }
    recorded
        .iter()
        .map(|row| {
            let url: Option<String> = row.try_get("pullRequestUrl")?;
            let number: Option<i32> = row.try_get("pullRequestNumber")?;
            Ok(describe_opened_pull_request(
                number.map(i64::from),
                url.as_deref().unwrap_or_default(),
            ))
        })
        .collect()
}

/// The comment that tells the thread how its run ended (`composeOutcomeBody`).
pub async fn compose_outcome_body(
    pool: &PgPool,
    run: &FinishedGitHubRun,
    context: &ReplyContext,
    run_url: &str,
) -> Result<String, sqlx::Error> {
    Ok(match run.status.as_str() {
        // One run's own acknowledgement closed out, with the run's link: three cancelled
        // runs must not each announce a count of the thread's.
        "Cancelled" => reply_composer::cancelled_run(run_url),
        "NoFixFound" => reply_composer::no_change_proposed(run.error_message.as_deref(), run_url),
        "Completed" => reply_composer::completed(
            &context.github.command_type,
            PULL_REQUEST,
            run_url,
            &build_result_lines(pool, run, context).await?,
        ),
        _ => reply_composer::failed(run.error_message.as_deref(), run_url),
    })
}

/// How the delivery of an outcome went (`GitHubOutcomeDelivery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutcomeDelivery {
    /// GitHub took the write: the run is marked reported.
    Delivered,
    /// GitHub refuses it every time: the run is marked, and not tried again.
    RefusedForGood {
        /// What GitHub answered.
        reason: String,
    },
    /// GitHub may take it later: the run is tried again after a while.
    Failed {
        /// What GitHub answered, or what failed on the way.
        reason: String,
        /// The earliest GitHub asked to be tried again, when it asked.
        retry_not_before: Option<DateTime<Utc>>,
    },
}

/// What a person reads when the server has no GitHub App to answer as.
pub const NO_GITHUB_APP_MESSAGE: &str = "This OneUptime server has no GitHub App configured (GITHUB_APP_ID and GITHUB_APP_PRIVATE_KEY are not set), so it cannot answer on GitHub.";

/// Posts the run's outcome in its thread, editing the acknowledgement when there is one,
/// and says how it went (`deliverOutcome`): delivered; refused for good (the thread
/// deleted, the repository archived, the App without the permission), so the sweep marks
/// the run and stops; or failed in a way GitHub may get over (an outage, a rate limit), so
/// the sweep tries again later. Marks nothing itself. Fails only when the run's pull
/// requests cannot be read, which leaves the run to the next tick.
pub async fn deliver_outcome(
    pool: &PgPool,
    github_app: Option<&GitHubApp>,
    dashboard_url: &str,
    run: &FinishedGitHubRun,
    context: &ReplyContext,
    now: DateTime<Utc>,
) -> Result<OutcomeDelivery, sqlx::Error> {
    let run_url = build_run_url(dashboard_url, run.project_id, run.id);
    let body = compose_outcome_body(pool, run, context, &run_url).await?;
    let number = context.conversation_number();
    let written: Result<_, ReplyError> = async {
        let app = github_app.ok_or_else(|| ReplyError::Failed(NO_GITHUB_APP_MESSAGE.to_string()))?;
        let writer = app
            .conversation_writer(ConversationRepository {
                installation_id: &context.github.installation_id,
                organization_name: &context.github.organization_name,
                repository_name: &context.github.repository_name,
            })
            .await?;
        match context.acknowledgement_comment_id {
            Some(acknowledgement) => {
                if let Err(update_error) = writer.update_issue_comment(acknowledgement, &body).await {
                    // The acknowledgement is gone - deleting a bot's comment is an ordinary
                    // thing to do. Edited for ever, the outcome would never land: a second
                    // comment is far better than silence.
                    tracing::info!(
                        "Could not edit the acknowledgement comment for run {} ({update_error}); posting the outcome as a new comment.",
                        run.id
                    );
                    writer.create_issue_comment(number, &body).await?;
                }
            }
            None => {
                writer.create_issue_comment(number, &body).await?;
            }
        }
        Ok(writer)
    }
    .await;
    let writer = match written {
        Ok(writer) => writer,
        Err(error) => {
            let verdict = judge(&error, now);
            tracing::warn!(
                "Could not post the GitHub outcome for run {}: {}",
                run.id,
                verdict.reason
            );
            return Ok(if verdict.is_permanent {
                OutcomeDelivery::RefusedForGood {
                    reason: verdict.reason,
                }
            } else {
                OutcomeDelivery::Failed {
                    reason: verdict.reason,
                    retry_not_before: verdict.retry_not_before,
                }
            });
        }
    };
    // The reaction is a nicety and never decides whether the run was answered: the comment
    // has landed, and posting it again because a reaction failed would be a duplicate.
    if let Some(comment_id) = context.trigger_comment_id {
        let reaction = if run.status == "Completed" {
            GitHubReaction::Rocket
        } else {
            GitHubReaction::Confused
        };
        writer
            .add_reaction_to_comment(number, comment_id, context.trigger_comment_kind, reaction)
            .await;
    }
    Ok(OutcomeDelivery::Delivered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(task_context: Value) -> FinishedGitHubRun {
        FinishedGitHubRun {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            status: "Completed".to_string(),
            error_message: None,
            task_context: Some(task_context),
        }
    }

    fn conversation(extra: Value) -> Value {
        let mut github = json!({
            "codeRepositoryId": "repo",
            "installationId": "4242",
            "organizationName": "Acme",
            "repositoryName": "Web",
            "commandType": "Implement",
            "instruction": "fix it",
            "issueNumber": 9,
        });
        if let (Some(github), Some(extra)) = (github.as_object_mut(), extra.as_object()) {
            github.extend(extra.clone());
        }
        json!({ "github": github })
    }

    #[test]
    fn the_runs_query_holds_the_partial_indexs_conditions() {
        let types: Vec<String> = ou_code_host::task_type::CodeFixTaskType::github_task_types()
            .iter()
            .map(|task_type| format!("'{}'", task_type.as_str()))
            .collect();
        for condition in [
            format!(r#""codeFixTaskType" IN ({})"#, types.join(", ")),
            r#""deletedAt" IS NULL"#.to_string(),
            r#"("taskContext" -> 'github') IS NOT NULL"#.to_string(),
            r#"("taskContext" #>> '{github,reportedToGitHubAt}') IS NULL"#.to_string(),
        ] {
            assert!(RUNS_AWAITING_REPORT_SQL.contains(&condition), "{condition}");
        }
    }

    #[test]
    fn a_run_is_owed_its_answer_once_and_only_with_a_usable_conversation() {
        let owed = needs_outcome_report(&run(conversation(json!({
            "triggerCommentId": 55,
            "triggerCommentKind": "ReviewComment",
            "acknowledgementCommentId": 0,
            "outcomeReportAttempts": 2,
        }))));
        let owed = owed.as_ref();
        assert_eq!(owed.map(|c| c.conversation_number()), Some(9));
        assert_eq!(owed.and_then(|c| c.trigger_comment_id), Some(55));
        assert_eq!(
            owed.map(|c| c.trigger_comment_kind),
            Some(GitHubCommentKind::ReviewComment)
        );
        assert_eq!(owed.and_then(|c| c.acknowledgement_comment_id), None);
        assert_eq!(owed.map(|c| c.outcome_report_attempts), Some(2));

        let answered = run(conversation(
            json!({ "reportedToGitHubAt": "2026-12-16T10:00:00.000Z" }),
        ));
        assert!(needs_outcome_report(&answered).is_none());
        assert!(has_reportable_context(&answered));

        let both = run(conversation(json!({ "pullRequestNumber": 3 })));
        assert!(needs_outcome_report(&both).is_none());
        assert!(!has_reportable_context(&both));
        assert!(!has_reportable_context(&run(json!({ "github": "broken" }))));
    }

    #[test]
    fn an_outcome_github_could_not_take_waits_two_five_then_fifteen_minutes() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        assert_eq!(
            next_outcome_report_at(1, now, None),
            now + Duration::minutes(2)
        );
        assert_eq!(
            next_outcome_report_at(2, now, None),
            now + Duration::minutes(5)
        );
        assert_eq!(
            next_outcome_report_at(3, now, None),
            now + Duration::minutes(15)
        );
        assert_eq!(
            next_outcome_report_at(40, now, None),
            now + Duration::minutes(15)
        );
        assert_eq!(
            next_outcome_report_at(0, now, None),
            now + Duration::minutes(2)
        );
        // GitHub asked for later: that wins; for sooner: the delay does.
        let later = now + Duration::minutes(30);
        assert_eq!(next_outcome_report_at(1, now, Some(later)), later);
        assert_eq!(
            next_outcome_report_at(3, now, Some(now + Duration::minutes(1))),
            now + Duration::minutes(15)
        );
        assert_eq!(iso_time(now), "2027-01-15T08:00:00.000Z");
    }

    #[test]
    fn only_the_runs_own_pull_requests_are_named_once_each() -> Result<(), &'static str> {
        let github =
            GitHubTaskContext::read(Some(&conversation(json!({})))).ok_or("no conversation")?;
        let reported = json!([
            "https://github.com/acme/web/pull/41",
            "https://github.com/ACME/WEB/pull/41",
            "https://github.com/acme/web/pull/42?x=1",
            "https://github.com/acme/other/pull/43",
            "https://github.com/acme/web/pull/044",
            "https://github.com/acme/web/pull/45/files",
            "http://github.com/acme/web/pull/46",
            "https://github.com/acme/web/pull/47",
            7,
        ]);
        let opened = read_opened_pull_requests(Some(&reported), &github);
        assert_eq!(
            opened,
            vec![
                OpenedPullRequest {
                    pull_request_number: 41,
                    pull_request_url: "https://github.com/acme/web/pull/41".to_string(),
                },
                OpenedPullRequest {
                    pull_request_number: 47,
                    pull_request_url: "https://github.com/acme/web/pull/47".to_string(),
                },
            ]
        );
        assert!(read_opened_pull_requests(Some(&json!("x")), &github).is_empty());
        // What the sweep reads them back from keeps everything else of the run's context.
        let mut stored = conversation(json!({ "acknowledgementCommentId": 9 }));
        stored["traceId"] = json!("t-1");
        let kept = with_opened_pull_request_urls(Some(&stored), &reported).ok_or("not kept")?;
        assert_eq!(kept["traceId"], json!("t-1"));
        assert_eq!(kept["github"]["acknowledgementCommentId"], json!(9));
        let urls: Vec<&str> = opened
            .iter()
            .map(|opened| opened.pull_request_url.as_str())
            .collect();
        assert_eq!(kept["github"]["openedPullRequestUrls"], json!(urls));
        assert_eq!(with_opened_pull_request_urls(None, &reported), None);
        let elsewhere = json!(["https://github.com/other/repo/pull/1"]);
        assert_eq!(
            with_opened_pull_request_urls(Some(&stored), &elsewhere),
            None
        );
        let many: Vec<String> = (1..=12)
            .map(|n| format!("https://github.com/acme/web/pull/{n}"))
            .collect();
        assert_eq!(
            read_opened_pull_requests(Some(&json!(many)), &github).len(),
            MAX_OPENED_PULL_REQUESTS
        );
        assert_eq!(
            describe_opened_pull_request(Some(41), "u"),
            "Opened #41 — u"
        );
        assert_eq!(
            describe_opened_pull_request(None, "u"),
            "Opened a pull request — u"
        );
        assert_eq!(
            build_run_url("https://h/dashboard/", Uuid::nil(), Uuid::nil()),
            format!(
                "https://h/dashboard/{}/code/tasks/{}",
                Uuid::nil(),
                Uuid::nil()
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn build_result_lines_covers_revise_ci_repair_and_review_commands(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mk_ctx = |cmd: &str| ReplyContext {
            github: GitHubTaskContext {
                code_repository_id: Uuid::new_v4().to_string(),
                installation_id: "1".to_string(),
                organization_name: "acme".to_string(),
                repository_name: "api".to_string(),
                command_type: cmd.to_string(),
                issue_number: None,
                pull_request_number: Some(7),
            },
            trigger_comment_id: None,
            trigger_comment_kind: GitHubCommentKind::IssueComment,
            acknowledgement_comment_id: None,
            opened_pull_request_urls: None,
            outcome_report_attempts: 0,
        };
        let mut run = FinishedGitHubRun {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            status: "Completed".to_string(),
            error_message: None,
            task_context: Some(json!({
                "ciFailureAutoRepair": {
                    "pullRequestRecordId": Uuid::new_v4().to_string(),
                    "codeRepositoryId": Uuid::new_v4().to_string(),
                    "pullRequestNumber": 7,
                    "triggerSource": "github_check_run",
                    "attemptNumber": 2,
                    "maxAttempts": 3,
                    "headRefName": "fix-ci",
                    "headSha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "failingCheckNames": ["unit-tests"],
                    "failureSummary": "unit tests failed"
                }
            })),
        };
        let ci_lines = build_result_lines(&pool, &run, &mk_ctx("Revise")).await?;
        assert!(ci_lines[0].contains("attempt 2 of 3"));

        run.task_context = Some(json!({}));
        let rev_lines = build_result_lines(&pool, &run, &mk_ctx("Revise")).await?;
        assert!(rev_lines[0].contains("Please re-review"));

        let review_lines = build_result_lines(&pool, &run, &mk_ctx("Review")).await?;
        assert!(review_lines[0].contains("My review is posted"));
        Ok(())
    }
}
