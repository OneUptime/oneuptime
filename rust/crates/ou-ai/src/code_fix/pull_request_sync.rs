//! OneUptime AI's pull requests followed until they are merged or closed (Node's
//! `AIAgent:SyncPullRequestStates` and `FixPullRequestRead`): each open one is read from its
//! host - GitHub as the OneUptime GitHub App, GitLab (a merge request), Forgejo and Gitea
//! through the repository's connection - and what was read is written to its row.
//!
//! What a read writes (`FixPullRequestRead.record`):
//! - its state, once it is no longer open, and once merged the commit it merged as and when;
//! - its CI conclusion when it changed (`ciStatus`, `ciStatusAt`) - red on a regression-test
//!   pull request is the failure it exists for - with the line the run's activity shows for it;
//! - when the sweep reads it next (`nextSyncAt`).
//!
//! And what follows from a new state: the exception a merged fix was for is resolved, and
//! one whose fix was closed unmerged gets no more automatic fixes (`aiFixDeclinedAt`); the
//! open postmortem action items a merged pull request was opened for are done, as the
//! incident's feed says.
//!
//! How often: on GitHub, Node read a pull request once a day where the installation's pull
//! request webhook deliveries arrived (`GitHubPullRequestDeliveries`), and on every run
//! where they did not. This server records no deliveries, so every open pull request is read
//! on every run, as Node read those. The longest overdue are read first, and those never
//! read before them all, so a run its deadline stops is carried on by the next.
//!
//! A pull request whose host cannot be read now - its installation not its project's, the
//! App uninstalled or suspended, a connection gone or refused, nothing configured to reach
//! the host with - is passed by and stays due. One whose read fails does not stop the
//! others.
//!
//! Not ported (the job's entry in `ou_workers::not_ported`): repairing a fix's failing CI
//! (`CiFailureAutoRepair`), the repository's lessons from a merged or closed pull request
//! (`CodeRepositoryLessonStore`), and the production check a merged fix is watched with
//! (`fieldsWhenMerged`), which nothing here watches yet (`AIAgent:VerifyFixesInProduction`).

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_code_host::ci_status::{CodeHostCiSummary, FixPullRequestCiStatus};
use ou_code_host::github::app::pull_request_sync::PullRequestSyncToken;
use ou_code_host::github::app::{GitHubApp, GitHubAppError};
use ou_code_host::github::binding::is_repository_installation_bound;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::kind::CodeRepositoryType;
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

use crate::code_fix::pull_request_opener::CodeHosts;
use crate::store::{AiPipelineStore, AppendRunEventInput, PgAiPipelinesStore};
use crate::AiError;

/// The job's name, as Node's `RunCron` knows it.
pub const SYNC_PULL_REQUEST_STATES_JOB_NAME: &str = "AIAgent:SyncPullRequestStates";

/// When a pull request read now is read again: on the next run, half an hour later
/// (`NEXT_RUN_READ_INTERVAL_MINUTES`), five minutes short so the next run finds it due.
pub const NEXT_RUN_READ_INTERVAL_MINUTES: i64 = 25;

/// The most open pull requests one run reads (Node's `LIMIT_MAX`).
const MAX_DUE_PULL_REQUESTS: i64 = 10_000;

/// The colour of the feed entry an action item done by its pull request writes (`Green500`).
const ACTION_ITEM_DONE_COLOR: &str = "#22c55e";

/// The open pull requests due for a read, with their repositories: one never read, or with
/// new commits, is due now; the longest overdue first, those never read before them.
const DUE_PULL_REQUESTS_SQL: &str = r#"SELECT pr."_id", pr."projectId", pr."aiRunId",
       pr."pullRequestNumber", pr."headRefName", pr."repoOrganizationName", pr."repoName",
       pr."ciStatus",
       cr."_id" AS "repositoryId", cr."projectId" AS "repositoryProjectId",
       cr."organizationName", cr."repositoryName", cr."gitHubAppInstallationId",
       cr."repositoryHostedAt"
FROM "AIAgentTaskPullRequest" pr
LEFT JOIN "CodeRepository" cr
  ON cr."_id" = pr."codeRepositoryId" AND cr."deletedAt" IS NULL
WHERE pr."deletedAt" IS NULL
  AND pr."pullRequestState" = 'open'
  AND (pr."nextSyncAt" IS NULL OR pr."nextSyncAt" <= $1)
ORDER BY pr."nextSyncAt" ASC NULLS FIRST, pr."_id" ASC
LIMIT $2"#;

/// What a read writes: the state once it is no longer open, the merge fields once merged,
/// the CI when it changed, and when it is read next.
const RECORD_READ_SQL: &str = r#"UPDATE "AIAgentTaskPullRequest"
SET "pullRequestState" = COALESCE($2, "pullRequestState"),
    "mergeCommitSha" = COALESCE($3, "mergeCommitSha"),
    "mergedAt" = COALESCE($4, "mergedAt"),
    "ciStatus" = COALESCE($5, "ciStatus"),
    "ciStatusAt" = CASE WHEN $5::text IS NULL THEN "ciStatusAt" ELSE $6 END,
    "nextSyncAt" = $7,
    "version" = "version" + 1,
    "updatedAt" = now()
WHERE "_id" = $1 AND "deletedAt" IS NULL"#;

/// How a sweep went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// The open pull requests due for a read.
    pub due: usize,
    /// Those read from their host and written.
    pub read: usize,
    /// Those passed by: their host cannot be read now, and they stay due.
    pub passed_by: usize,
    /// Those whose read or write failed: they stay due.
    pub failed: usize,
    /// Whether the deadline stopped the sweep before its last.
    pub stopped_at_deadline: bool,
}

impl SyncReport {
    /// The run's summary, as the job's history shows it.
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "{SYNC_PULL_REQUEST_STATES_JOB_NAME}: read {} of {} due pull request(s) from their hosts",
            self.read, self.due
        );
        if self.passed_by > 0 {
            summary.push_str(&format!(
                "; passed by {} whose host cannot be read now",
                self.passed_by
            ));
        }
        if self.failed > 0 {
            summary.push_str(&format!("; {} could not be read or written", self.failed));
        }
        if self.stopped_at_deadline {
            summary.push_str("; stopped at its deadline, the next run carries on");
        }
        summary
    }
}

/// What reads the hosts for the sweep: the database, the OneUptime GitHub App when one is
/// configured, and the transport GitLab, Forgejo and Gitea are reached through.
#[derive(Clone)]
pub struct PullRequestSync {
    pool: PgPool,
    db: Arc<PgService>,
    store: PgAiPipelinesStore,
    github_app: Option<Arc<GitHubApp>>,
    code_hosts: Option<CodeHosts>,
}

impl std::fmt::Debug for PullRequestSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PullRequestSync")
            .field("github_app", &self.github_app)
            .field("code_hosts", &self.code_hosts)
            .finish_non_exhaustive()
    }
}

/// A due pull request, with its repository.
#[derive(Debug, Clone)]
struct DuePullRequest {
    id: Uuid,
    project_id: Uuid,
    ai_run_id: Option<Uuid>,
    number: Option<i64>,
    head_ref_name: Option<String>,
    organization_name: Option<String>,
    repository_name: Option<String>,
    ci_status: Option<String>,
    repository: Option<DueRepository>,
}

/// A due pull request's repository.
#[derive(Debug, Clone)]
struct DueRepository {
    id: Uuid,
    project_id: Option<Uuid>,
    organization_name: Option<String>,
    repository_name: Option<String>,
    github_app_installation_id: Option<String>,
    repository_hosted_at: Option<String>,
}

impl DuePullRequest {
    /// `acme/api#7`, for the logs.
    fn label(&self) -> String {
        format!(
            "{}/{}#{}",
            self.organization_name.as_deref().unwrap_or_default(),
            self.repository_name.as_deref().unwrap_or_default(),
            self.number.unwrap_or_default()
        )
    }
}

/// What was read of one pull request on its host.
#[derive(Debug, Clone)]
struct PullRequestRead {
    state: PullRequestState,
    merge_commit_sha: Option<String>,
    merged_at: Option<DateTime<Utc>>,
    ci: Option<CodeHostCiSummary>,
    label: String,
}

/// What became of one pull request this run.
enum Outcome {
    Read(PullRequestRead),
    PassedBy,
    Failed,
}

/// What one run keeps while it goes, so each installation, binding, connection and recipe
/// is asked for once a run.
#[derive(Default)]
struct Sweep {
    tokens: HashMap<String, PullRequestSyncToken>,
    /// Installations whose token could not be had this run - uninstalled, suspended, or
    /// GitHub down: their other pull requests are passed by, one token request a run each.
    dead_installations: HashSet<String>,
    bound: HashMap<(Uuid, String), bool>,
    connections: HashMap<Uuid, Option<CodeHostConnectionApi>>,
    task_types: HashMap<Uuid, CodeFixTaskType>,
    told_no_github_app: bool,
    told_no_code_hosts: bool,
    report: SyncReport,
}

/// A text column that says something.
fn text_of(row: &sqlx::postgres::PgRow, column: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(row
        .try_get::<Option<String>, _>(column)?
        .filter(|value| !value.trim().is_empty()))
}

impl PullRequestSync {
    /// A sweep over `pool`, whose records' service is `db` (hooks and all).
    pub fn new(pool: PgPool, db: Arc<PgService>) -> Self {
        Self {
            store: PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&db)),
            pool,
            db,
            github_app: None,
            code_hosts: None,
        }
    }

    /// Reads GitHub's pull requests as `github_app`; without one, they are passed by.
    #[must_use]
    pub fn with_github_app(mut self, github_app: Arc<GitHubApp>) -> Self {
        self.github_app = Some(github_app);
        self
    }

    /// Reads GitLab's, Forgejo's and Gitea's through `code_hosts`; without them, they are
    /// passed by.
    #[must_use]
    pub fn with_code_hosts(mut self, code_hosts: CodeHosts) -> Self {
        self.code_hosts = Some(code_hosts);
        self
    }

    /// Reads every due open pull request from its host and writes what was read, starting
    /// none once `deadline_passed` says so. Fails only when the due pull requests, or an
    /// installation's binding, cannot be read from the database.
    pub async fn run(
        &self,
        deadline_passed: &(dyn Fn() -> bool + Sync),
    ) -> Result<SyncReport, AiError> {
        let due = self.due_pull_requests(Utc::now()).await?;
        let mut sweep = Sweep::default();
        sweep.report.due = due.len();
        if due.is_empty() {
            return Ok(sweep.report);
        }
        tracing::debug!(
            "Syncing state for {} open AI agent pull request(s)",
            due.len()
        );
        for pull_request in &due {
            if deadline_passed() {
                sweep.report.stopped_at_deadline = true;
                break;
            }
            let on_github = pull_request.repository.as_ref().is_none_or(|repository| {
                CodeRepositoryType::read(repository.repository_hosted_at.as_deref())
                    == CodeRepositoryType::GitHub
            });
            let outcome = if on_github {
                self.read_on_github(pull_request, &mut sweep).await?
            } else {
                self.read_on_code_host(pull_request, &mut sweep).await
            };
            match outcome {
                Outcome::Read(read) => match self.record(pull_request, read, &mut sweep).await {
                    Ok(()) => sweep.report.read += 1,
                    Err(error) => {
                        tracing::error!(
                            pull_request_id = %pull_request.id,
                            "Failed to sync state for AI agent pull request {}: {error}",
                            pull_request.id
                        );
                        sweep.report.failed += 1;
                    }
                },
                Outcome::PassedBy => sweep.report.passed_by += 1,
                Outcome::Failed => sweep.report.failed += 1,
            }
        }
        if sweep.report.stopped_at_deadline {
            tracing::warn!(
                "{SYNC_PULL_REQUEST_STATES_JOB_NAME}: started {} of {} before its deadline passed; its next run carries on with the rest.",
                sweep.report.read + sweep.report.passed_by + sweep.report.failed,
                sweep.report.due
            );
        }
        Ok(sweep.report)
    }

    /// The open pull requests due for a read now.
    async fn due_pull_requests(&self, now: DateTime<Utc>) -> Result<Vec<DuePullRequest>, AiError> {
        let rows = sqlx::query(DUE_PULL_REQUESTS_SQL)
            .bind(now)
            .bind(MAX_DUE_PULL_REQUESTS)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
        rows.iter()
            .map(|row| {
                let repository = match row.try_get::<Option<Uuid>, _>("repositoryId")? {
                    Some(id) => Some(DueRepository {
                        id,
                        project_id: row.try_get("repositoryProjectId")?,
                        organization_name: text_of(row, "organizationName")?,
                        repository_name: text_of(row, "repositoryName")?,
                        github_app_installation_id: text_of(row, "gitHubAppInstallationId")?,
                        repository_hosted_at: text_of(row, "repositoryHostedAt")?,
                    }),
                    None => None,
                };
                Ok(DuePullRequest {
                    id: row.try_get("_id")?,
                    project_id: row.try_get("projectId")?,
                    ai_run_id: row.try_get("aiRunId")?,
                    number: row
                        .try_get::<Option<i32>, _>("pullRequestNumber")?
                        .map(i64::from)
                        .filter(|number| *number > 0),
                    head_ref_name: text_of(row, "headRefName")?,
                    organization_name: text_of(row, "repoOrganizationName")?,
                    repository_name: text_of(row, "repoName")?,
                    ci_status: text_of(row, "ciStatus")?,
                    repository,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(database_error)
    }

    /// A pull request on GitHub, read as the App with its installation's token - once the
    /// installation is checked to be its repository's project's.
    async fn read_on_github(
        &self,
        pull_request: &DuePullRequest,
        sweep: &mut Sweep,
    ) -> Result<Outcome, AiError> {
        let Some(repository) = pull_request.repository.as_ref() else {
            return Ok(Outcome::PassedBy);
        };
        let installation_id = repository.github_app_installation_id.as_deref();
        let organization_name = pull_request
            .organization_name
            .as_deref()
            .or(repository.organization_name.as_deref());
        let repository_name = pull_request
            .repository_name
            .as_deref()
            .or(repository.repository_name.as_deref());
        let (Some(installation_id), Some(organization_name), Some(repository_name), Some(number)) = (
            installation_id,
            organization_name,
            repository_name,
            pull_request.number,
        ) else {
            return Ok(Outcome::PassedBy);
        };
        if sweep.dead_installations.contains(installation_id) {
            return Ok(Outcome::PassedBy);
        }
        // This sweep runs across every tenant, so a repository row naming an installation
        // its project does not own would read another tenant's repositories: the binding
        // is read from the project, never trusted from the row.
        let Some(project_id) = repository.project_id else {
            return Ok(Outcome::PassedBy);
        };
        let binding = (project_id, installation_id.to_string());
        let is_bound = match sweep.bound.get(&binding) {
            Some(is_bound) => *is_bound,
            None => {
                let is_bound = is_repository_installation_bound(
                    &self.db,
                    Some(project_id),
                    Some(installation_id),
                )
                .await?;
                sweep.bound.insert(binding, is_bound);
                is_bound
            }
        };
        if !is_bound {
            tracing::error!(
                code_repository_id = %repository.id,
                "Skipping pull request sync for code repository {}: GitHub App installation {installation_id} is not bound to its project.",
                repository.id
            );
            return Ok(Outcome::PassedBy);
        }
        let Some(github_app) = self.github_app.as_deref() else {
            if !sweep.told_no_github_app {
                tracing::warn!(
                    "This server has no GitHub App configured (GITHUB_APP_ID and GITHUB_APP_PRIVATE_KEY), so AI pull requests on GitHub are not read."
                );
                sweep.told_no_github_app = true;
            }
            return Ok(Outcome::PassedBy);
        };
        if !sweep.tokens.contains_key(installation_id) {
            match github_app.pull_request_sync_token(installation_id).await {
                Ok(token) => {
                    sweep.tokens.insert(installation_id.to_string(), token);
                }
                Err(error) => {
                    sweep.dead_installations.insert(installation_id.to_string());
                    if error == GitHubAppError::InstallationNotFound {
                        tracing::warn!(
                            "GitHub App installation {installation_id} not found while syncing AI agent pull requests: skipping its pull requests"
                        );
                    } else {
                        tracing::warn!(
                            "Could not get a token for GitHub App installation {installation_id} (suspended, or GitHub is down), so its pull requests are skipped this run: {error}"
                        );
                    }
                    return Ok(Outcome::PassedBy);
                }
            }
        }
        let Some(token) = sweep.tokens.get(installation_id) else {
            return Ok(Outcome::PassedBy);
        };
        let label = format!("{organization_name}/{repository_name}#{number}");
        let merge = match github_app
            .pull_request_merge(token, organization_name, repository_name, number)
            .await
        {
            Ok(merge) => merge,
            Err(GitHubAppError::InstallationNotFound) => {
                sweep.dead_installations.insert(installation_id.to_string());
                return Ok(Outcome::PassedBy);
            }
            Err(error) => {
                // One unreachable pull request must not stop the sweep.
                tracing::error!(
                    pull_request_id = %pull_request.id,
                    "Failed to sync state for AI agent pull request {label}: {error}"
                );
                return Ok(Outcome::Failed);
            }
        };
        // The check runs of its head branch, read even when it just left open: the
        // conclusion of that last read is the one its merged fix is counted with. A failed
        // read of them never stops the state's.
        let mut ci = None;
        if let Some(head_ref_name) = pull_request
            .head_ref_name
            .as_deref()
            .filter(|_| token.reads_check_runs)
        {
            match github_app
                .check_runs_conclusion(token, organization_name, repository_name, head_ref_name)
                .await
            {
                Ok(summary) => ci = Some(summary),
                Err(error) => tracing::warn!(
                    "Failed to read check runs for AI agent pull request {label}, leaving its CI as it was: {error}"
                ),
            }
        }
        Ok(Outcome::Read(PullRequestRead {
            state: merge.state,
            merge_commit_sha: merge.merge_commit_sha,
            merged_at: merge.merged_at,
            ci,
            label,
        }))
    }

    /// A pull (or merge) request on GitLab, Forgejo or Gitea, read through its repository's
    /// connection (`syncPullRequestOnCodeHost`): a repository that cannot be reached that
    /// way now - its token refused, its connection gone, a server only the project's Runner
    /// reaches - is passed by and read on a later run.
    async fn read_on_code_host(&self, pull_request: &DuePullRequest, sweep: &mut Sweep) -> Outcome {
        let (Some(repository), Some(number)) =
            (pull_request.repository.as_ref(), pull_request.number)
        else {
            return Outcome::PassedBy;
        };
        let Some(code_hosts) = self.code_hosts.as_ref() else {
            if !sweep.told_no_code_hosts {
                tracing::warn!(
                    "This server reaches no GitLab, Forgejo or Gitea, so AI pull requests there are not read."
                );
                sweep.told_no_code_hosts = true;
            }
            return Outcome::PassedBy;
        };
        let api = match sweep.connections.entry(repository.id) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(unknown) => {
                match code_hosts.connection_api(&repository.id.to_string()).await {
                    Ok(api) => unknown.insert(api),
                    Err(error) => {
                        tracing::error!(
                            pull_request_id = %pull_request.id,
                            "Failed to sync state for AI agent pull request {}: {error}",
                            pull_request.id
                        );
                        return Outcome::Failed;
                    }
                }
            }
        };
        let Some(api) = api.as_mut() else {
            return Outcome::PassedBy;
        };
        let label = pull_request.label();
        // GitLab answers a merge request's head pipeline with its state; Forgejo and Gitea
        // answer the commit statuses of its head apart.
        let answered = match (&api.gitlab, &api.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .get_merge_request_state(&api.gitlab_project, number)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .get_pull_request_state(&api.owner, &api.name, number)
                    .await
            }
            (None, None) => return Outcome::PassedBy,
        };
        let mut read = api.settle(answered).await;
        if let (Ok(status), Some(forgejo), Some(head_ref_name)) = (
            read.as_mut(),
            api.forgejo.as_ref(),
            pull_request.head_ref_name.as_deref(),
        ) {
            // The CI read never stops the state's.
            match forgejo
                .get_ci_summary(&api.owner, &api.name, head_ref_name)
                .await
            {
                Ok(summary) => status.ci = Some(summary),
                Err(error) => tracing::debug!(
                    "Could not read the CI of AI agent pull request {label}: {}",
                    error.message
                ),
            }
        }
        match read {
            Ok(status) => Outcome::Read(PullRequestRead {
                state: status.state,
                merge_commit_sha: status.merge_commit_sha,
                merged_at: status.merged_at,
                ci: status.ci,
                label,
            }),
            Err(error) => {
                // One unreachable pull request must not stop the sweep.
                tracing::error!(
                    pull_request_id = %pull_request.id,
                    "Failed to sync state for AI agent pull request {label}: {}",
                    error.message
                );
                Outcome::Failed
            }
        }
    }

    /// The recipe of run `ai_run_id`, read once a run (`getTaskTypeForRun`): a run that
    /// names none - from before recipes - is an exception's fix.
    async fn task_type_of(
        &self,
        ai_run_id: Uuid,
        sweep: &mut Sweep,
    ) -> Result<CodeFixTaskType, AiError> {
        if let Some(task_type) = sweep.task_types.get(&ai_run_id) {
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
        sweep.task_types.insert(ai_run_id, task_type);
        Ok(task_type)
    }

    /// Writes what was read (`FixPullRequestRead.record`), then what follows from a new state
    /// or CI, best effort. Fails when the row cannot be written.
    async fn record(
        &self,
        pull_request: &DuePullRequest,
        read: PullRequestRead,
        sweep: &mut Sweep,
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
                        self.task_type_of(ai_run_id, sweep).await?,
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
        sqlx::query(RECORD_READ_SQL)
            .bind(pull_request.id)
            .bind(new_state.map(PullRequestState::as_str))
            .bind(merge_commit_sha.as_deref())
            .bind(merged_at)
            .bind(ci_change.as_ref().map(|(ci_status, _)| ci_status.as_str()))
            .bind(now)
            .bind(now + Duration::minutes(NEXT_RUN_READ_INTERVAL_MINUTES))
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

/// A database failure, as the job reports it.
fn database_error(error: sqlx::Error) -> AiError {
    AiError::Internal(format!(
        "{SYNC_PULL_REQUEST_STATES_JOB_NAME} could not read or write its pull requests: {error}"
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

    #[test]
    fn a_report_says_what_was_read_passed_by_and_failed() {
        let report = SyncReport {
            due: 5,
            read: 3,
            passed_by: 1,
            failed: 1,
            stopped_at_deadline: true,
        };
        assert_eq!(
            report.summary(),
            "AIAgent:SyncPullRequestStates: read 3 of 5 due pull request(s) from their hosts; passed by 1 whose host cannot be read now; 1 could not be read or written; stopped at its deadline, the next run carries on"
        );
        assert_eq!(
            SyncReport::default().summary(),
            "AIAgent:SyncPullRequestStates: read 0 of 0 due pull request(s) from their hosts"
        );
    }
}
