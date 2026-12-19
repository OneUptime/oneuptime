//! `POST /ai-agent-task-pull-request/revert-pull-request` (Node's `GitRevertPullRequest`,
//! #13180): one click reverts a merged fix of OneUptime AI's that production showed made things
//! worse, with no model deciding what to change.
//!
//! The caller must be able to read the pull request - its run, and every private incident and
//! alert it carries, as every read of pull requests is held to - and to ask AI in its repository.
//! The pull request must be merged, marked regressed in production, and know the commit it merged
//! as. A revert already opened, or a revert task that is queued, at work or done, is answered
//! again rather than made twice; a short lock keeps two clicks at once from making two.
//!
//! The revert is a Code task in the fix's repository: its Runner reverts the merge commit with
//! `git revert` on a branch of its own and opens the revert pull (or merge) request. The task
//! carries what the fix carried - its incidents and alerts, its insight, its Data Security issue -
//! so the same people may read it, and one that carries a private record is not told what
//! production showed.
//!
//! Not ported (#14464): Node first opened the revert itself through the host's API when the merge
//! commit only modified or removed at most 15 files that no later commit touched
//! (`tryDirectCodeHostRevert`, through `CodeHostWriter`, which this server does not have). Every
//! revert here is the Runner's, as Node's was whenever that did not apply.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_code_host::hosts::types::is_commit_sha;
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};
use sqlx::types::Json as SqlJson;
use sqlx::Row;
use uuid::Uuid;

use super::access::{select_of, table, CODE_TASK_ASK_REFUSED_MESSAGE};
use super::context::carried_records;
use super::writes::assert_can_start;
use super::{
    is_valid_branch_name, start_task, utf16_prefix, CodeTaskApiState, StartedTask, TurnLinks,
    MAX_MESSAGE_LENGTH,
};
use crate::code_fix::ci_log::redact_ci_text;
use crate::governance::untrusted_line;
use crate::suspect_commits::short_commit_sha;

/// A pull request the caller may not read, or none (`REVERT_PULL_REQUEST_NOT_FOUND_MESSAGE`).
pub const REVERT_PULL_REQUEST_NOT_FOUND_MESSAGE: &str =
    "Pull request not found, or you do not have access to it.";

/// A pull request still open, or closed unmerged.
pub const REVERT_NOT_MERGED_MESSAGE: &str =
    "Only merged pull requests can be reverted with a Git revert pull request.";

/// A merged fix production did not show made things worse.
pub const REVERT_NOT_REGRESSED_MESSAGE: &str =
    "A Git revert pull request can only be opened for a fix marked as regressed in production.";

/// A merged pull request whose merge commit was not read.
pub const REVERT_NO_MERGE_COMMIT_MESSAGE: &str = "This pull request did not record a valid merge commit SHA, so it cannot be reverted automatically.";

/// A pull request of no repository OneUptime knows.
pub const REVERT_NO_REPOSITORY_MESSAGE: &str =
    "This pull request is not linked to a connected code repository.";

/// A second click while the first one's revert is being made.
pub const REVERT_BEING_CREATED_MESSAGE: &str = "A Git revert pull request is already being created for this fix. Please wait a moment and try again.";

/// Where the lock two clicks at once are told apart by is kept (`REVERT_PR_LOCK_NAMESPACE`).
const REVERT_PR_LOCK_NAMESPACE: &str = "fix-production-revert-pr";

/// How long it is held at most (`REVERT_PR_LOCK_TTL_SECONDS`).
const REVERT_PR_LOCK_TTL: Duration = Duration::from_secs(120);

/// The longest a branch name is (`buildRevertBranchName`'s cut).
const MAX_REVERT_BRANCH_NAME_LENGTH: usize = 100;

/// The longest note a task's context holds (`CODE_TASK_LIMITS.maxNoteLength`).
pub(super) const MAX_NOTE_LENGTH: usize = 4000;

/// What the revert task's note is labelled.
const REVERT_NOTE_LABEL: &str = "Regressed fix revert details";

/// The statuses a run ends in (`AIRunStatusHelper.terminalStatuses`).
pub(super) const TERMINAL_STATUSES: [&str; 5] =
    ["Completed", "NoFixFound", "Error", "Cancelled", "Stale"];

/// How a revert was made: opened on the host, or queued for a Runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevertMode {
    /// The revert pull request is open.
    Opened,
    /// A Runner reverts it and opens the pull request.
    Queued,
}

impl RevertMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Opened => "Opened",
            Self::Queued => "Queued",
        }
    }
}

/// What a click on Open revert made, or found made already (`GitRevertPullRequestResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertResult {
    pub mode: RevertMode,
    /// Whether an earlier click made it.
    pub already_existed: bool,
    pub branch_name: Option<String>,
    pub pull_request_url: Option<String>,
    pub pull_request_number: Option<i64>,
    pub commit_sha: Option<String>,
    /// The revert task's run, when a Runner makes it.
    pub ai_run_id: Option<Uuid>,
}

impl RevertResult {
    /// The route's answer: what the Dashboard reads (`runId` when a Runner makes it, the pull
    /// request's address when it is open).
    pub fn to_json(&self) -> Value {
        let mut answer = Map::new();
        answer.insert("mode".to_string(), json!(self.mode.as_str()));
        answer.insert("alreadyExisted".to_string(), json!(self.already_existed));
        if let Some(url) = self
            .pull_request_url
            .as_deref()
            .filter(|url| !url.is_empty())
        {
            answer.insert("pullRequestUrl".to_string(), json!(url));
        }
        if let Some(number) = self.pull_request_number.filter(|number| *number != 0) {
            answer.insert("pullRequestNumber".to_string(), json!(number));
        }
        if let Some(branch) = self
            .branch_name
            .as_deref()
            .filter(|branch| !branch.is_empty())
        {
            answer.insert("branchName".to_string(), json!(branch));
        }
        if let Some(sha) = self.commit_sha.as_deref().filter(|sha| !sha.is_empty()) {
            answer.insert("commitSha".to_string(), json!(sha));
        }
        if let Some(run_id) = self.ai_run_id {
            answer.insert("runId".to_string(), json!(run_id.to_string()));
        }
        Value::Object(answer)
    }
}

/// The revert's branch (`buildRevertBranchName`): `oneuptime-revert-`, the pull request's number,
/// and the merge commit's short SHA - with `-<n>` for a later attempt - or a fixed name when that
/// is no branch name Git takes.
pub fn build_revert_branch_name(
    pull_request_number: Option<i64>,
    merge_commit_sha: &str,
    suffix: Option<u32>,
) -> String {
    let short_sha: String = short_commit_sha(merge_commit_sha)
        .to_lowercase()
        .chars()
        .filter(|character| matches!(character, '0'..='9' | 'a'..='f'))
        .take(12)
        .collect();
    let number_part = pull_request_number
        .filter(|number| *number > 0)
        .map(|number| format!("pr-{number}-"))
        .unwrap_or_default();
    let suffix_part = suffix
        .filter(|suffix| *suffix > 1)
        .map(|suffix| format!("-{suffix}"))
        .unwrap_or_default();
    let sha_part = if short_sha.is_empty() {
        "fix"
    } else {
        short_sha.as_str()
    };
    let candidate = format!("oneuptime-revert-{number_part}{sha_part}{suffix_part}");
    let candidate = utf16_prefix(&candidate, MAX_REVERT_BRANCH_NAME_LENGTH).to_string();
    if is_valid_branch_name(&candidate) {
        candidate
    } else {
        format!("oneuptime-revert-fix{suffix_part}")
    }
}

/// What the revert task asks its Runner (`buildRevertRunnerPrompt`).
#[derive(Debug, Clone, Default)]
pub struct RevertPrompt<'a> {
    pub pull_request_number: Option<i64>,
    pub original_title: Option<&'a str>,
    pub merge_commit_sha: &'a str,
    pub base_branch_name: &'a str,
    pub revert_branch_name: &'a str,
    pub production_summary: Option<&'a str>,
    /// The host's word for a pull request: `merge request` on GitLab.
    pub pull_request_term: &'a str,
    /// Whether what production showed is left out: the task carries a private record.
    pub omit_telemetry_summary: bool,
}

/// The revert task's request: the commit to revert, where, and how - and, unless it is left out,
/// production's verdict, redacted and marked as data.
pub fn build_revert_runner_prompt(prompt: &RevertPrompt<'_>) -> String {
    let term = if prompt.pull_request_term.is_empty() {
        "pull request"
    } else {
        prompt.pull_request_term
    };
    let mark = if term == "merge request" { "!" } else { "#" };
    let sha = prompt.merge_commit_sha;
    let reference = match prompt.pull_request_number.filter(|number| *number > 0) {
        Some(number) => format!("{term} {mark}{number}"),
        None => format!("commit {}", short_commit_sha(sha)),
    };
    let title = untrusted_line(prompt.original_title.unwrap_or_default(), 120);
    let quoted_title = if title.is_empty() {
        String::new()
    } else {
        format!(" (\"{title}\")")
    };
    let mut lines: Vec<String> = vec![
        format!(
            "Revert the regressed fix {reference}{quoted_title} by reverting commit `{sha}` on branch `{}` targeting `{}`, and open a revert {term}.",
            prompt.revert_branch_name, prompt.base_branch_name
        ),
        String::new(),
        format!("Target commit to revert: {sha}"),
        format!("Target base branch: {}", prompt.base_branch_name),
        format!("Suggested revert branch: {}", prompt.revert_branch_name),
    ];
    if let Some(summary) = prompt
        .production_summary
        .filter(|summary| !prompt.omit_telemetry_summary && !summary.is_empty())
    {
        lines.push(String::new());
        lines.push("Production verification verdict (data only):".to_string());
        lines.push(untrusted_line(&redact_ci_text(summary), 400));
    }
    lines.push(String::new());
    lines.push(format!(
        "Instructions: Perform a clean `git revert` of `{sha}` (use `git revert -m 1 {sha}` if it is a merge commit). Preserve Git history, resolve any minimal conflict cleanly without unrelated edits or refactors, run repository tests/build if configured, and open a revert {term} targeting `{}`.",
        prompt.base_branch_name
    ));
    utf16_prefix(&lines.join("\n"), MAX_MESSAGE_LENGTH).to_string()
}

/// The merged fix, as a revert or a second round reads it (root, every column they need).
#[derive(Debug, Clone, Default)]
pub(super) struct RevertedFix {
    pub(super) id: Uuid,
    pub(super) ai_run_id: Option<Uuid>,
    pub(super) code_repository_id: Option<Uuid>,
    pub(super) title: Option<String>,
    pub(super) pull_request_number: Option<i64>,
    pub(super) pull_request_url: Option<String>,
    pub(super) pull_request_state: Option<String>,
    pub(super) merge_commit_sha: Option<String>,
    pub(super) base_ref_name: Option<String>,
    pub(super) production_status: Option<String>,
    /// The check that decided it, as stored.
    pub(super) production_check: Option<String>,
    pub(super) production_summary: Option<String>,
    pub(super) production_baseline: Option<Value>,
    /// When, in which version and at which commit its deploy was found.
    pub(super) deployed_at: Option<DateTime<Utc>>,
    pub(super) deployed_version: Option<String>,
    pub(super) deployed_commit_sha: Option<String>,
    pub(super) carried_incident_ids: Vec<String>,
    pub(super) carried_alert_ids: Vec<String>,
}

impl RevertedFix {
    /// What an earlier click made (`productionBaseline.revert`).
    fn revert_evidence(&self) -> Option<&Map<String, Value>> {
        self.production_baseline
            .as_ref()
            .and_then(|baseline| baseline.get("revert"))
            .and_then(Value::as_object)
    }
}

/// The run that opened the fix, with what its task's first turn adds (`readOriginalRun`).
#[derive(Debug, Clone, Default)]
pub(super) struct OriginalRun {
    pub(super) code_task_id: Option<Uuid>,
    pub(super) triggered_by_ai_insight_id: Option<Uuid>,
    pub(super) triggered_by_data_security_issue_id: Option<Uuid>,
    pub(super) triggered_by_telemetry_exception_id: Option<Uuid>,
    pub(super) triggered_by_incident_id: Option<Uuid>,
    pub(super) triggered_by_alert_id: Option<Uuid>,
    pub(super) carried_incident_ids: Vec<String>,
    pub(super) carried_alert_ids: Vec<String>,
    pub(super) task_context: Option<Value>,
}

/// The incidents and alerts a run's request context names (`CarriedRecords.ofTaskContext`).
fn carried_by_task_context(task_context: Option<&Value>) -> (Vec<String>, Vec<String>) {
    let context: Vec<Value> = task_context
        .and_then(|context| context.get("request"))
        .and_then(|request| request.get("context"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    carried_records(&context)
}

/// An id as the lists keep it: a UUID in lower case (`CarriedRecords.readId`).
fn list_id(id: Uuid) -> String {
    id.to_string()
}

/// `lists`, each id once, in the order first named (`CarriedRecords.merge`).
fn merged(lists: &[&[String]]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in lists.iter().flat_map(|list| list.iter()) {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids
}

/// Whether the merged fix `pull_request_id` carries a private incident or alert, and the task
/// its run is a turn of (the privacy read of `FixRegressionFollowUp.postProductionVerdictComment`):
/// what the pull request lists, and - when it lists none - what its run carries, names in its
/// request and was started for.
pub(crate) async fn fix_privacy(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    pull_request_id: Uuid,
) -> Result<(bool, Option<Uuid>), DbError> {
    let Some(fix) = read_fix(pool, project_id, pull_request_id).await? else {
        return Ok((false, None));
    };
    let listed = !fix.carried_incident_ids.is_empty() || !fix.carried_alert_ids.is_empty();
    let run = match (fix.ai_run_id, listed) {
        (Some(ai_run_id), false) => read_original_run(pool, project_id, ai_run_id).await?,
        _ => None,
    };
    let (incidents, alerts) = collect_carried_records(&fix, run.as_ref());
    Ok((
        !incidents.is_empty() || !alerts.is_empty(),
        run.and_then(|run| run.code_task_id),
    ))
}

/// What a revert of `fix` carries (`collectCarriedRecords`): what the pull request lists, what
/// its run lists, names in its request and was started for. A second round carries the same.
pub(super) fn collect_carried_records(
    fix: &RevertedFix,
    run: Option<&OriginalRun>,
) -> (Vec<String>, Vec<String>) {
    let Some(run) = run else {
        return (
            merged(&[&fix.carried_incident_ids]),
            merged(&[&fix.carried_alert_ids]),
        );
    };
    let (context_incidents, context_alerts) = carried_by_task_context(run.task_context.as_ref());
    let started_for_incident: Vec<String> = run
        .triggered_by_incident_id
        .map(list_id)
        .into_iter()
        .collect();
    let started_for_alert: Vec<String> =
        run.triggered_by_alert_id.map(list_id).into_iter().collect();
    (
        merged(&[
            &fix.carried_incident_ids,
            &run.carried_incident_ids,
            &context_incidents,
            &started_for_incident,
        ]),
        merged(&[
            &fix.carried_alert_ids,
            &run.carried_alert_ids,
            &context_alerts,
            &started_for_alert,
        ]),
    )
}

/// What a statement failed with, as a server error.
fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("Reverting a regressed fix failed: {error}"))
}

/// A list of ids a row keeps as JSON, as the lists keep them.
fn ids_at(row: &sqlx::postgres::PgRow, column: &str) -> Result<Vec<String>, DbError> {
    let mut ids: Vec<String> = Vec::new();
    let values = row
        .try_get::<Option<Value>, _>(column)
        .map_err(failed)?
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    for value in &values {
        let Some(id) = value
            .as_str()
            .map(|id| id.trim().to_lowercase())
            .filter(|id| id.len() == 36 && Uuid::parse_str(id).is_ok())
        else {
            continue;
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// A text column, none when empty.
fn text_at(row: &sqlx::postgres::PgRow, column: &str) -> Result<Option<String>, DbError> {
    Ok(row
        .try_get::<Option<String>, _>(column)
        .map_err(failed)?
        .filter(|text| !text.is_empty()))
}

const REVERTED_FIX_SQL: &str = r#"SELECT "_id", "aiRunId", "codeRepositoryId", "title",
       "pullRequestNumber"::bigint AS "pullRequestNumber", "pullRequestUrl", "pullRequestState",
       "mergeCommitSha", "baseRefName", "productionStatus", "productionCheck",
       "productionSummary", "productionBaseline", "deployedAt", "deployedVersion",
       "deployedCommitSha", "carriedIncidentIds", "carriedAlertIds"
FROM "AIAgentTaskPullRequest"
WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

const ORIGINAL_RUN_SQL: &str = r#"SELECT "_id", "codeTaskId", "taskContext", "triggeredByIncidentId",
       "triggeredByAlertId", "triggeredByAiInsightId", "triggeredByDataSecurityIssueId",
       "triggeredByTelemetryExceptionId", "carriedIncidentIds", "carriedAlertIds"
FROM "AIRun"
WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

const RUN_STATUS_SQL: &str = r#"SELECT "status" FROM "AIRun"
WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#;

const PERSIST_REVERT_SQL: &str = r#"UPDATE "AIAgentTaskPullRequest"
SET "productionBaseline" = CASE WHEN jsonb_typeof("productionBaseline") = 'object'
        THEN "productionBaseline" ELSE CAST('{}' AS jsonb) END
        || jsonb_build_object('revert', CAST($2 AS jsonb)),
    "version" = "version" + 1,
    "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// The click on Open revert of `props` (`GitRevertPullRequest.createRevertPullRequest`): the
/// revert of the pull request `pull_request_id`, made now or found made already.
pub(crate) async fn create_revert_pull_request(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    user_id: Uuid,
    pull_request_id: Uuid,
) -> Result<RevertResult, DbError> {
    // 1. The caller may read it: its run, and every private record it carries.
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(pull_request_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let readable = state
        .db
        .find_by(
            table("AIAgentTaskPullRequest")?,
            query,
            Some(&select_of(&["_id"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await?;
    if readable.rows.is_empty() {
        return Err(DbError::NotFound(
            REVERT_PULL_REQUEST_NOT_FOUND_MESSAGE.to_string(),
        ));
    }

    // 2. All of it, as the server.
    let fix = read_fix(state.pool(), project_id, pull_request_id)
        .await?
        .ok_or_else(|| DbError::NotFound(REVERT_PULL_REQUEST_NOT_FOUND_MESSAGE.to_string()))?;
    if fix.pull_request_state.as_deref() != Some("merged") {
        return Err(DbError::BadData(REVERT_NOT_MERGED_MESSAGE.to_string()));
    }
    if fix.production_status.as_deref() != Some("Regressed") {
        return Err(DbError::BadData(REVERT_NOT_REGRESSED_MESSAGE.to_string()));
    }
    let merge_commit_sha = fix
        .merge_commit_sha
        .as_deref()
        .map(str::trim)
        .filter(|sha| is_commit_sha(sha))
        .map(str::to_string)
        .ok_or_else(|| DbError::BadData(REVERT_NO_MERGE_COMMIT_MESSAGE.to_string()))?;
    let repository_id = fix
        .code_repository_id
        .ok_or_else(|| DbError::BadData(REVERT_NO_REPOSITORY_MESSAGE.to_string()))?;

    // 3. They may read its repository and ask AI in it.
    let access = state.access(props, project_id);
    let repository = access.get_readable_repository(repository_id).await?;
    if !access.can_ask(repository_id).await? {
        return Err(DbError::NotAuthorized(
            CODE_TASK_ASK_REFUSED_MESSAGE.to_string(),
        ));
    }

    // 4. A revert made already is answered again.
    if let Some(existing) = existing_revert(state, project_id, fix.revert_evidence()).await? {
        return Ok(existing);
    }

    // 5. Of two clicks at once, one makes it.
    let lock_key = format!("{REVERT_PR_LOCK_NAMESPACE}-{project_id}:{pull_request_id}");
    if !acquire_lock(state, &lock_key).await {
        let fresh = read_fix(state.pool(), project_id, pull_request_id).await?;
        let evidence = fresh.as_ref().and_then(RevertedFix::revert_evidence);
        if let Some(existing) = existing_revert(state, project_id, evidence).await? {
            return Ok(existing);
        }
        return Err(DbError::BadData(REVERT_BEING_CREATED_MESSAGE.to_string()));
    }
    let made = async {
        let original_run = match fix.ai_run_id {
            Some(ai_run_id) => read_original_run(state.pool(), project_id, ai_run_id).await?,
            None => None,
        };
        let (carried_incidents, carried_alerts) =
            collect_carried_records(&fix, original_run.as_ref());
        let carries_private_records = !carried_incidents.is_empty() || !carried_alerts.is_empty();

        // The Runner reverts it, while AI can work in the repository for the caller now.
        assert_can_start(state, props, project_id, &repository).await?;
        let term = CodeRepositoryType::read(repository.repository_hosted_at.as_deref())
            .pull_request_term();
        let base_branch_name = [
            fix.base_ref_name.as_deref(),
            repository.main_branch_name.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|branch| !branch.is_empty())
        .unwrap_or("main")
        .to_string();
        let revert_branch_name =
            build_revert_branch_name(fix.pull_request_number, &merge_commit_sha, None);
        let message = build_revert_runner_prompt(&RevertPrompt {
            pull_request_number: fix.pull_request_number,
            original_title: fix.title.as_deref(),
            merge_commit_sha: &merge_commit_sha,
            base_branch_name: &base_branch_name,
            revert_branch_name: &revert_branch_name,
            production_summary: fix.production_summary.as_deref(),
            pull_request_term: term,
            omit_telemetry_summary: carries_private_records,
        });
        let note = revert_note(
            &fix,
            &merge_commit_sha,
            &base_branch_name,
            &revert_branch_name,
        );
        let mut git_revert = Map::new();
        git_revert.insert(
            "originalPullRequestId".to_string(),
            json!(fix.id.to_string()),
        );
        if let Some(number) = fix.pull_request_number.filter(|number| *number != 0) {
            git_revert.insert("originalPullRequestNumber".to_string(), json!(number));
        }
        git_revert.insert(
            "originalMergeCommitSha".to_string(),
            json!(merge_commit_sha),
        );
        git_revert.insert("revertBranchName".to_string(), json!(revert_branch_name));
        git_revert.insert("baseBranchName".to_string(), json!(base_branch_name));
        let run = original_run.as_ref();
        let ai_run_id = start_task(
            state,
            project_id,
            StartedTask {
                user_id: Some(user_id),
                repository_id: repository.id,
                message: &message,
                context: vec![json!({
                    "type": "Note",
                    "label": REVERT_NOTE_LABEL,
                    "text": note,
                })],
                ai_insight_id: run.and_then(|run| run.triggered_by_ai_insight_id),
                holds_to: &[],
                base_branch: Some(&base_branch_name),
                links: TurnLinks {
                    data_security_issue_id: run
                        .and_then(|run| run.triggered_by_data_security_issue_id),
                    carried_incident_ids: carried_incidents,
                    carried_alert_ids: carried_alerts,
                    task_context: Map::from_iter([(
                        "gitRevert".to_string(),
                        Value::Object(git_revert),
                    )]),
                    ..TurnLinks::default()
                },
            },
        )
        .await?;
        persist_revert_evidence(
            state,
            fix.id,
            json!({
                "mode": RevertMode::Queued.as_str(),
                "branchName": revert_branch_name,
                "aiRunId": ai_run_id.to_string(),
                "triggeredByUserId": user_id.to_string(),
                "createdAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            }),
        )
        .await;
        Ok(RevertResult {
            mode: RevertMode::Queued,
            already_existed: false,
            branch_name: Some(revert_branch_name),
            pull_request_url: None,
            pull_request_number: None,
            commit_sha: None,
            ai_run_id: Some(ai_run_id),
        })
    }
    .await;
    release_lock(state, &lock_key).await;
    made
}

/// What the revert task's note says of the fix it reverts.
fn revert_note(
    fix: &RevertedFix,
    merge_commit_sha: &str,
    base_branch_name: &str,
    revert_branch_name: &str,
) -> String {
    let mut lines = vec![format!("Original pull request ID: {}", fix.id)];
    if let Some(number) = fix.pull_request_number.filter(|number| *number != 0) {
        lines.push(format!("Original pull request number: {number}"));
    }
    if let Some(url) = fix
        .pull_request_url
        .as_deref()
        .filter(|url| !url.is_empty())
    {
        lines.push(format!("Original pull request URL: {url}"));
    }
    lines.push(format!("Merge commit SHA to revert: {merge_commit_sha}"));
    lines.push(format!("Target base branch: {base_branch_name}"));
    lines.push(format!("Suggested revert branch: {revert_branch_name}"));
    utf16_prefix(&lines.join("\n"), MAX_NOTE_LENGTH).to_string()
}

/// The merged fix `pull_request_id` of the project, as the server reads it.
pub(super) async fn read_fix(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    pull_request_id: Uuid,
) -> Result<Option<RevertedFix>, DbError> {
    let Some(row) = sqlx::query(REVERTED_FIX_SQL)
        .bind(pull_request_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
    else {
        return Ok(None);
    };
    Ok(Some(RevertedFix {
        id: row.try_get("_id").map_err(failed)?,
        ai_run_id: row.try_get("aiRunId").map_err(failed)?,
        code_repository_id: row.try_get("codeRepositoryId").map_err(failed)?,
        title: text_at(&row, "title")?,
        pull_request_number: row.try_get("pullRequestNumber").map_err(failed)?,
        pull_request_url: text_at(&row, "pullRequestUrl")?,
        pull_request_state: text_at(&row, "pullRequestState")?,
        merge_commit_sha: text_at(&row, "mergeCommitSha")?,
        base_ref_name: text_at(&row, "baseRefName")?,
        production_status: text_at(&row, "productionStatus")?,
        production_check: text_at(&row, "productionCheck")?,
        production_summary: text_at(&row, "productionSummary")?,
        production_baseline: row.try_get("productionBaseline").map_err(failed)?,
        deployed_at: row.try_get("deployedAt").map_err(failed)?,
        deployed_version: text_at(&row, "deployedVersion")?,
        deployed_commit_sha: text_at(&row, "deployedCommitSha")?,
        carried_incident_ids: ids_at(&row, "carriedIncidentIds")?,
        carried_alert_ids: ids_at(&row, "carriedAlertIds")?,
    }))
}

/// One run of the project, as the revert reads it.
async fn read_run_row(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    run_id: Uuid,
) -> Result<Option<OriginalRun>, DbError> {
    let Some(row) = sqlx::query(ORIGINAL_RUN_SQL)
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
    else {
        return Ok(None);
    };
    Ok(Some(OriginalRun {
        code_task_id: row.try_get("codeTaskId").map_err(failed)?,
        triggered_by_ai_insight_id: row.try_get("triggeredByAiInsightId").map_err(failed)?,
        triggered_by_data_security_issue_id: row
            .try_get("triggeredByDataSecurityIssueId")
            .map_err(failed)?,
        triggered_by_telemetry_exception_id: row
            .try_get("triggeredByTelemetryExceptionId")
            .map_err(failed)?,
        triggered_by_incident_id: row.try_get("triggeredByIncidentId").map_err(failed)?,
        triggered_by_alert_id: row.try_get("triggeredByAlertId").map_err(failed)?,
        carried_incident_ids: ids_at(&row, "carriedIncidentIds")?,
        carried_alert_ids: ids_at(&row, "carriedAlertIds")?,
        task_context: row.try_get("taskContext").map_err(failed)?,
    }))
}

/// The run that opened the fix (`readOriginalRun`): a reply turn takes from its task's first
/// turn the insight and Data Security issue it does not name, and carries what that one carries,
/// names in its request and was started for.
async fn read_original_run(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    ai_run_id: Uuid,
) -> Result<Option<OriginalRun>, DbError> {
    Ok(read_run_and_first_turn(pool, project_id, ai_run_id)
        .await?
        .map(|(mut run, first_turn)| {
            if let Some(first_turn) = first_turn {
                take_from_first_turn(&mut run, &first_turn);
            }
            run
        }))
}

/// The run `ai_run_id` of the project and, when it is a reply, its task's first turn.
pub(super) async fn read_run_and_first_turn(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    ai_run_id: Uuid,
) -> Result<Option<(OriginalRun, Option<OriginalRun>)>, DbError> {
    let Some(run) = read_run_row(pool, project_id, ai_run_id).await? else {
        return Ok(None);
    };
    let first_turn = match run.code_task_id.filter(|task_id| *task_id != ai_run_id) {
        Some(task_id) => read_run_row(pool, project_id, task_id).await?,
        None => None,
    };
    Ok(Some((run, first_turn)))
}

/// What a reply turn takes from its task's first turn (`readOriginalRun`): the insight and Data
/// Security issue it does not name, and what that one carries, names in its request and was
/// started for.
pub(super) fn take_from_first_turn(run: &mut OriginalRun, first_turn: &OriginalRun) {
    if run.triggered_by_ai_insight_id.is_none() {
        run.triggered_by_ai_insight_id = first_turn.triggered_by_ai_insight_id;
    }
    if run.triggered_by_data_security_issue_id.is_none() {
        run.triggered_by_data_security_issue_id = first_turn.triggered_by_data_security_issue_id;
    }
    let (context_incidents, context_alerts) =
        carried_by_task_context(first_turn.task_context.as_ref());
    let first_incident: Vec<String> = first_turn
        .triggered_by_incident_id
        .map(list_id)
        .into_iter()
        .collect();
    let first_alert: Vec<String> = first_turn
        .triggered_by_alert_id
        .map(list_id)
        .into_iter()
        .collect();
    run.carried_incident_ids = merged(&[
        &run.carried_incident_ids,
        &first_turn.carried_incident_ids,
        &context_incidents,
        &first_incident,
    ]);
    run.carried_alert_ids = merged(&[
        &run.carried_alert_ids,
        &first_turn.carried_alert_ids,
        &context_alerts,
        &first_alert,
    ]);
}

/// The revert an earlier click made, when it still stands (`checkExistingRevert`): a revert
/// pull request opened, or a revert task queued, at work or done - one that failed or was
/// stopped is made again.
async fn existing_revert(
    state: &CodeTaskApiState,
    project_id: Uuid,
    evidence: Option<&Map<String, Value>>,
) -> Result<Option<RevertResult>, DbError> {
    let Some(evidence) = evidence else {
        return Ok(None);
    };
    let text = |key: &str| {
        evidence
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let mode = text("mode");
    if mode.as_deref() == Some("Opened") {
        if let Some(url) = text("pullRequestUrl") {
            return Ok(Some(RevertResult {
                mode: RevertMode::Opened,
                already_existed: true,
                branch_name: text("branchName"),
                pull_request_url: Some(url),
                pull_request_number: evidence
                    .get("pullRequestNumber")
                    .and_then(Value::as_i64)
                    .filter(|number| *number != 0),
                commit_sha: text("commitSha"),
                ai_run_id: None,
            }));
        }
    }
    if mode.as_deref() != Some("Queued") {
        return Ok(None);
    }
    let Some(run_id) = text("aiRunId").and_then(|id| Uuid::parse_str(id.trim()).ok()) else {
        return Ok(None);
    };
    let status: Option<Option<String>> = sqlx::query_scalar(RUN_STATUS_SQL)
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(state.pool())
        .await
        .map_err(failed)?;
    let Some(status) = status else {
        return Ok(None);
    };
    let stands = match status.as_deref().filter(|status| !status.is_empty()) {
        None => true,
        Some(status) => status == "Completed" || !TERMINAL_STATUSES.contains(&status),
    };
    Ok(stands.then(|| RevertResult {
        mode: RevertMode::Queued,
        already_existed: true,
        branch_name: text("branchName"),
        pull_request_url: None,
        pull_request_number: None,
        commit_sha: None,
        ai_run_id: Some(run_id),
    }))
}

/// Keeps what the click made on the fix (`persistRevertEvidence`), beside what its baseline
/// holds. A failure is logged: the revert is made either way.
async fn persist_revert_evidence(state: &CodeTaskApiState, pull_request_id: Uuid, evidence: Value) {
    let written = sqlx::query(PERSIST_REVERT_SQL)
        .bind(pull_request_id)
        .bind(SqlJson(evidence))
        .execute(state.pool())
        .await;
    if let Err(error) = written {
        tracing::error!(
            "GitRevertPullRequest: failed to persist revert evidence on PR {pull_request_id}: {error}"
        );
    }
}

/// The lock of one fix's revert (`acquireLock`) - or of its second round, whose lock is held as
/// long: taken, or held by another click. Without a cache to take it in, the revert goes ahead
/// on what the database says, as Node's does.
pub(super) async fn acquire_lock(state: &CodeTaskApiState, key: &str) -> bool {
    let Some(cache) = state.counters.as_ref() else {
        return true;
    };
    match cache
        .set_if_absent(key, "1".to_string(), REVERT_PR_LOCK_TTL)
        .await
    {
        Ok(taken) => taken,
        Err(error) => {
            tracing::debug!(
                "GitRevertPullRequest: dedupe lock unavailable for {key} (proceeding with DB dedupe): {error}"
            );
            true
        }
    }
}

/// Lets the lock go (`releaseLock`).
pub(super) async fn release_lock(state: &CodeTaskApiState, key: &str) {
    let Some(cache) = state.counters.as_ref() else {
        return;
    };
    if let Err(error) = cache.delete_if_value(key, "1").await {
        tracing::debug!("GitRevertPullRequest: could not release lock for {key}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MERGE_SHA: &str = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";

    #[test]
    fn a_revert_branch_is_named_by_its_pull_request_and_short_sha() {
        assert_eq!(
            build_revert_branch_name(Some(42), MERGE_SHA, None),
            "oneuptime-revert-pr-42-1a2b3c4"
        );
        assert!(is_valid_branch_name(&build_revert_branch_name(
            Some(42),
            MERGE_SHA,
            None
        )));
        assert_eq!(
            build_revert_branch_name(Some(42), MERGE_SHA, Some(2)),
            "oneuptime-revert-pr-42-1a2b3c4-2"
        );
        assert_eq!(
            build_revert_branch_name(None, MERGE_SHA, None),
            "oneuptime-revert-1a2b3c4"
        );
        // No number, a first attempt's suffix and no SHA to name it by.
        assert_eq!(
            build_revert_branch_name(Some(0), "", Some(1)),
            "oneuptime-revert-fix"
        );
        // An abbreviated SHA is kept as written, held to twelve characters.
        assert_eq!(
            build_revert_branch_name(Some(7), "ABCDEF0123456789", None),
            "oneuptime-revert-pr-7-abcdef0"
        );
        assert_eq!(
            build_revert_branch_name(Some(7), "abc-def", None),
            "oneuptime-revert-pr-7-abcdef"
        );
    }

    #[test]
    fn the_runner_is_told_what_to_revert_and_production_s_verdict_is_redacted_data() {
        let prompt = build_revert_runner_prompt(&RevertPrompt {
            pull_request_number: Some(42),
            original_title: Some("Fix checkout"),
            merge_commit_sha: MERGE_SHA,
            base_branch_name: "main",
            revert_branch_name: "oneuptime-revert-pr-42-1a2b3c4",
            production_summary: Some("Failed with glpat-secret1234567890"),
            pull_request_term: "merge request",
            omit_telemetry_summary: false,
        });
        assert!(prompt.contains("merge request !42"), "{prompt}");
        assert!(prompt.contains(&format!("git revert -m 1 {MERGE_SHA}")));
        assert!(!prompt.contains("glpat-secret1234567890"), "{prompt}");
        assert!(prompt.contains("Production verification verdict (data only):"));
        assert!(prompt.starts_with(&format!(
            "Revert the regressed fix merge request !42 (\"Fix checkout\") by reverting commit `{MERGE_SHA}` on branch `oneuptime-revert-pr-42-1a2b3c4` targeting `main`, and open a revert merge request.\n\nTarget commit to revert: {MERGE_SHA}\nTarget base branch: main\nSuggested revert branch: oneuptime-revert-pr-42-1a2b3c4\n"
        )));
        assert!(prompt.ends_with(
            "run repository tests/build if configured, and open a revert merge request targeting `main`."
        ));
    }

    #[test]
    fn a_revert_carrying_a_private_record_is_not_told_what_production_showed() {
        let prompt = build_revert_runner_prompt(&RevertPrompt {
            pull_request_number: None,
            original_title: None,
            merge_commit_sha: MERGE_SHA,
            base_branch_name: "develop",
            revert_branch_name: "oneuptime-revert-1a2b3c4",
            production_summary: Some("Exception happened 18 times"),
            pull_request_term: "pull request",
            omit_telemetry_summary: true,
        });
        assert!(!prompt.contains("Exception happened 18 times"));
        assert!(!prompt.contains("Production verification verdict"));
        assert!(prompt.starts_with(&format!(
            "Revert the regressed fix commit 1a2b3c4 by reverting commit `{MERGE_SHA}` on branch"
        )));
        assert!(prompt.contains("open a revert pull request targeting `develop`."));
    }

    #[test]
    fn a_revert_carries_what_its_pull_request_and_run_carry_each_once() {
        let incident = "0f5a8f2e-6b8f-4b55-9a7e-1d2c3b4a5f60";
        let other_incident = "1e6b9f3f-7c90-4c66-8b8f-2e3d4c5b6a71";
        let alert = Uuid::parse_str("2f7ca040-8da1-4d77-9c90-3f4e5d6c7b82").unwrap_or_default();
        let fix = RevertedFix {
            carried_incident_ids: vec![incident.to_string()],
            ..RevertedFix::default()
        };
        assert_eq!(
            collect_carried_records(&fix, None),
            (vec![incident.to_string()], Vec::new())
        );
        let run = OriginalRun {
            triggered_by_alert_id: Some(alert),
            carried_incident_ids: vec![incident.to_string()],
            task_context: Some(json!({ "request": { "context": [
                { "type": "Incident", "recordId": other_incident.to_uppercase() },
                { "type": "Note", "recordId": "not-a-record" },
            ] } })),
            ..OriginalRun::default()
        };
        assert_eq!(
            collect_carried_records(&fix, Some(&run)),
            (
                vec![incident.to_string(), other_incident.to_string()],
                vec![alert.to_string()]
            )
        );
    }

    #[test]
    fn the_answer_holds_only_what_the_revert_has() {
        let run_id = Uuid::parse_str("3a8db151-9eb2-4e88-8da1-4a5f6e7d8c93").unwrap_or_default();
        let queued = RevertResult {
            mode: RevertMode::Queued,
            already_existed: false,
            branch_name: Some("oneuptime-revert-pr-42-1a2b3c4".to_string()),
            pull_request_url: None,
            pull_request_number: None,
            commit_sha: None,
            ai_run_id: Some(run_id),
        };
        assert_eq!(
            queued.to_json(),
            json!({
                "mode": "Queued",
                "alreadyExisted": false,
                "branchName": "oneuptime-revert-pr-42-1a2b3c4",
                "runId": run_id.to_string(),
            })
        );
        let opened = RevertResult {
            mode: RevertMode::Opened,
            already_existed: true,
            branch_name: None,
            pull_request_url: Some("https://github.com/acme/web/pull/43".to_string()),
            pull_request_number: Some(43),
            commit_sha: Some("abc1234".to_string()),
            ai_run_id: None,
        };
        assert_eq!(
            opened.to_json(),
            json!({
                "mode": "Opened",
                "alreadyExisted": true,
                "pullRequestUrl": "https://github.com/acme/web/pull/43",
                "pullRequestNumber": 43,
                "commitSha": "abc1234",
            })
        );
    }

    #[test]
    fn the_note_names_the_fix_and_where_its_revert_goes() {
        let fix = RevertedFix {
            id: Uuid::parse_str("4b9ec262-afc3-4f99-9eb2-5b6a7f8e9da4").unwrap_or_default(),
            pull_request_number: Some(42),
            pull_request_url: Some("https://github.com/acme/web/pull/42".to_string()),
            ..RevertedFix::default()
        };
        assert_eq!(
            revert_note(&fix, MERGE_SHA, "main", "oneuptime-revert-pr-42-1a2b3c4"),
            format!(
                "Original pull request ID: 4b9ec262-afc3-4f99-9eb2-5b6a7f8e9da4\nOriginal pull request number: 42\nOriginal pull request URL: https://github.com/acme/web/pull/42\nMerge commit SHA to revert: {MERGE_SHA}\nTarget base branch: main\nSuggested revert branch: oneuptime-revert-pr-42-1a2b3c4"
            )
        );
    }
}
