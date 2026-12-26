//! OneUptime AI's pull requests followed until they are merged or closed (Node's
//! `AIAgent:SyncPullRequestStates`): each open one is read from its host - GitHub as the
//! OneUptime GitHub App, GitLab (a merge request), Forgejo and Gitea through the repository's
//! connection - and what was read is written to its row, with what follows from it
//! ([`super::fix_pull_request_read`]).
//!
//! How often ([`next_github_read_at`]): on GitHub, once a day where the installation's pull
//! request webhooks reach this server ([`super::github_deliveries`]), which say when one is
//! merged, closed or gets new commits; on every run where they do not, and on every other
//! host. A run goes on after the pull request the last one started ([`ou_workers::rotation`]),
//! so one its deadline stops is carried on by the next.
//!
//! A pull request whose host cannot be read now - its installation not its project's, the
//! App uninstalled or suspended, a connection gone or refused, nothing configured to reach
//! the host with - is passed by and stays due. One whose read fails does not stop the
//! others. A Git server that does not answer is asked once a run, and the next run begins
//! behind the pull request it was asked for: one the server never answers for holds up no
//! other of that server's.
//!
//! One still open whose CI was read as failing is asked to be repaired
//! ([`super::ci_repair`]): how a failure on GitLab, Forgejo and Gitea is found, and one on
//! GitHub whose webhook was missed.
//!
//! A pull request read merged or closed has its lessons kept for its repository
//! ([`super::lessons::capture`]), on every host.
//!
//! Not ported (the job's entry in `ou_workers::not_ported`): the production watch of a merged
//! fix whose check this server does not run yet (`AIAgent:VerifyFixesInProduction` checks the
//! fixes of exceptions, slow operations and incidents' and alerts' root causes alone).

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_code_host::ci_status::FixPullRequestCiStatus;
use ou_code_host::github::app::pull_request_sync::PullRequestSyncToken;
use ou_code_host::github::app::{GitHubApp, GitHubAppError};
use ou_code_host::github::binding::is_repository_installation_bound;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::{CodeHostHttpError, CodeHostHttpErrorKind};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::PgService;
use ou_workers::execution::JobDeadline;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::code_fix::ci_repair::{is_red_and_open, CiRepairs};
use crate::code_fix::fix_pull_request_read::{
    FixPullRequestRead, FixPullRequestReads, FixPullRequestRow, RunTaskTypes,
};
use crate::code_fix::github_deliveries::GitHubDeliveries;
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::AiError;

/// The job's name, as Node's `RunCron` knows it.
pub const SYNC_PULL_REQUEST_STATES_JOB_NAME: &str = "AIAgent:SyncPullRequestStates";

/// When a pull request read now is read again: on the next run, half an hour later
/// (`NEXT_RUN_READ_INTERVAL_MINUTES`), five minutes short so the next run finds it due.
pub const NEXT_RUN_READ_INTERVAL_MINUTES: i64 = 25;

/// When one on GitHub is, where its installation's pull request webhooks arrive
/// (`GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES`): a day later, five minutes short, so the run
/// at the same time of day finds it due.
pub const GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES: i64 = 24 * 60 - 5;

/// How long a pull request whose CI still runs is read on every run
/// (`PENDING_CI_READ_HOURS`): a required check no workflow runs keeps CI pending for good, so
/// after six hours it is read once a day, as a settled one is.
pub const PENDING_CI_READ_HOURS: i64 = 6;

/// When a pull request on GitHub read now, its CI `ci` when it was read, is read next
/// (`nextGitHubReadAt`): on the next run where its installation's pull request webhooks do
/// not arrive. Where they do, a day later - or on the next run while its CI runs, for six
/// hours from when it was first seen so, unless the check suite webhooks arrive too, which
/// say when it finishes. `ci_status` and `ci_status_at` are the row's, as last read.
pub fn next_github_read_at(
    ci: Option<FixPullRequestCiStatus>,
    ci_status: Option<&str>,
    ci_status_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    pull_request_events_arrive: bool,
    check_suite_events_arrive: bool,
) -> DateTime<Utc> {
    if !pull_request_events_arrive {
        return now + Duration::minutes(NEXT_RUN_READ_INTERVAL_MINUTES);
    }
    // Pending since it was last seen to change: now, when it just did.
    let pending_since = if ci_status == Some(FixPullRequestCiStatus::Pending.as_str()) {
        ci_status_at
    } else {
        Some(now)
    };
    let is_settling = !check_suite_events_arrive
        && ci == Some(FixPullRequestCiStatus::Pending)
        && pending_since.is_some_and(|since| since > now - Duration::hours(PENDING_CI_READ_HOURS));
    now + Duration::minutes(if is_settling {
        NEXT_RUN_READ_INTERVAL_MINUTES
    } else {
        GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES
    })
}

/// The most open pull requests one run reads (Node's `LIMIT_MAX`).
const MAX_DUE_PULL_REQUESTS: i64 = 10_000;

/// The open pull requests due for a read, with their repositories and the Git server each is
/// on: one never read, or with new commits, is due now; the longest overdue first, those never
/// read before them.
const DUE_PULL_REQUESTS_SQL: &str = r#"SELECT pr."_id", pr."projectId", pr."aiRunId",
       pr."pullRequestNumber", pr."headRefName", pr."repoOrganizationName", pr."repoName",
       pr."ciStatus", pr."ciStatusAt",
       cr."_id" AS "repositoryId", cr."projectId" AS "repositoryProjectId",
       cr."organizationName", cr."repositoryName", cr."gitHubAppInstallationId",
       cr."repositoryHostedAt", server."hostUrl"
FROM "AIAgentTaskPullRequest" pr
LEFT JOIN "CodeRepository" cr
  ON cr."_id" = pr."codeRepositoryId" AND cr."deletedAt" IS NULL
LEFT JOIN "CodeRepositoryConnection" server
  ON server."_id" = cr."codeRepositoryConnectionId" AND server."deletedAt" IS NULL
WHERE pr."deletedAt" IS NULL
  AND pr."pullRequestState" = 'open'
  AND (pr."nextSyncAt" IS NULL OR pr."nextSyncAt" <= $1)
ORDER BY pr."nextSyncAt" ASC NULLS FIRST, pr."_id" ASC
LIMIT $2"#;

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
    cache: Arc<dyn CacheBackend>,
    reads: FixPullRequestReads,
    github_app: Option<Arc<GitHubApp>>,
    code_hosts: Option<CodeHosts>,
    deliveries: Option<GitHubDeliveries>,
    ci_repairs: Option<CiRepairs>,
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
    ci_status_at: Option<DateTime<Utc>>,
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
    /// The address of the Git server it is on, where a connection of the project's reaches it.
    server: Option<String>,
}

impl DuePullRequest {
    /// Its row, as a read of it is written to.
    fn row(&self) -> FixPullRequestRow {
        FixPullRequestRow {
            id: self.id,
            project_id: self.project_id,
            ai_run_id: self.ai_run_id,
            number: self.number,
            ci_status: self.ci_status.clone(),
        }
    }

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

/// What became of one pull request this run.
enum Outcome {
    /// Read, and when it is read next.
    Read(FixPullRequestRead, DateTime<Utc>),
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
    /// The Git servers that did not answer this run: their other pull requests are passed by,
    /// one read's time a run each.
    silent_servers: HashSet<String>,
    /// The first pull request a server did not answer for.
    first_unanswered: Option<Uuid>,
    task_types: RunTaskTypes,
    /// Whether an installation's pull request, and its check suite, webhooks arrive.
    events_arrive: HashMap<String, (bool, bool)>,
    told_no_github_app: bool,
    told_no_code_hosts: bool,
    report: SyncReport,
}

impl Sweep {
    /// Whether `pull_request` is on a Git server that did not answer this run.
    fn is_silent(&self, pull_request: &DuePullRequest) -> bool {
        server_of(pull_request).is_some_and(|server| self.silent_servers.contains(server))
    }

    /// Notes that the server `pull_request` is on did not answer, if that is what `error` says.
    fn note_silence(&mut self, pull_request: &DuePullRequest, error: &CodeHostHttpError) {
        // With a status the server answered; without one it is the server that is not reached,
        // whatever it is asked.
        let is_silent = error.status.is_none()
            && matches!(
                error.kind,
                CodeHostHttpErrorKind::Unavailable | CodeHostHttpErrorKind::NotAllowed
            );
        let Some(server) = server_of(pull_request).filter(|_| is_silent) else {
            return;
        };
        tracing::warn!(
            "The Git server {server} did not answer, so its other AI pull requests are skipped this run: {}",
            error.message
        );
        self.silent_servers.insert(server.to_string());
        self.first_unanswered.get_or_insert(pull_request.id);
    }
}

/// The address of the Git server a pull request is on.
fn server_of(pull_request: &DuePullRequest) -> Option<&str> {
    pull_request.repository.as_ref()?.server.as_deref()
}

/// A text column that says something.
fn text_of(row: &sqlx::postgres::PgRow, column: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(row
        .try_get::<Option<String>, _>(column)?
        .filter(|value| !value.trim().is_empty()))
}

impl PullRequestSync {
    /// A sweep over `pool`, whose records' service is `db` (hooks and all), keeping where a
    /// run stopped in `cache`.
    pub fn new(pool: PgPool, db: Arc<PgService>, cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            reads: FixPullRequestReads::new(pool.clone(), Arc::clone(&db)),
            pool,
            db,
            cache,
            github_app: None,
            code_hosts: None,
            deliveries: None,
            ci_repairs: None,
        }
    }

    /// Reads a pull request on GitHub once a day where its installation's webhooks arrive, as
    /// `deliveries` remembers; without them, on every run.
    #[must_use]
    pub fn with_deliveries(mut self, deliveries: GitHubDeliveries) -> Self {
        self.deliveries = Some(deliveries);
        self
    }

    /// Repairs an open pull request's failing CI with `ci_repairs`; without it, none is.
    #[must_use]
    pub fn with_ci_repairs(mut self, ci_repairs: CiRepairs) -> Self {
        self.ci_repairs = Some(ci_repairs);
        self
    }

    /// Keeps what a merged or closed pull request teaches its repository, with `capture`.
    #[must_use]
    pub fn with_lessons(
        mut self,
        capture: crate::code_fix::lessons::capture::LessonCapture,
    ) -> Self {
        self.reads = self.reads.with_lessons(capture);
        self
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

    /// Reads every due open pull request from its host and writes what was read, from the one
    /// after the last run's last, starting none once `deadline` has passed. Fails only when the
    /// due pull requests, or an installation's binding, cannot be read from the database.
    pub async fn run(&self, deadline: &JobDeadline) -> Result<SyncReport, AiError> {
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
        let cache = self.cache.as_ref();
        let last_started = read_cursor(cache, SYNC_PULL_REQUEST_STATES_JOB_NAME).await;
        let due = order_for_rotation(
            due,
            |pull_request| Some(pull_request.id.to_string()),
            last_started.as_deref(),
        );
        let mut rotation = RotationRun::new(cache, SYNC_PULL_REQUEST_STATES_JOB_NAME);
        for (key, pull_request) in &due {
            if sweep.is_silent(pull_request) {
                sweep.report.passed_by += 1;
                continue;
            }
            if !rotation.begin(key, deadline).await {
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
                Outcome::Read(read, next_read_at) => {
                    let is_red = is_red_and_open(read.state, read.ci.as_ref());
                    let written = self
                        .reads
                        .record(
                            &pull_request.row(),
                            read,
                            Some(next_read_at),
                            &mut sweep.task_types,
                        )
                        .await;
                    match written {
                        Ok(()) => {
                            sweep.report.read += 1;
                            if let Some(repairs) = self.ci_repairs.as_ref().filter(|_| is_red) {
                                repairs.on_read_red(pull_request.id).await;
                            }
                        }
                        Err(error) => {
                            tracing::error!(
                                pull_request_id = %pull_request.id,
                                "Failed to sync state for AI agent pull request {}: {error}",
                                pull_request.id
                            );
                            sweep.report.failed += 1;
                        }
                    }
                }
                Outcome::PassedBy => sweep.report.passed_by += 1,
                Outcome::Failed => sweep.report.failed += 1,
            }
        }
        sweep.report.stopped_at_deadline = rotation.stopped_at_deadline;
        // Every pull request up to this one had its turn; behind it stand those passed by
        // because of it.
        if let Some(first) = sweep
            .first_unanswered
            .filter(|_| !rotation.stopped_at_deadline)
        {
            rotation.go_on_after(&first.to_string()).await;
        }
        rotation.finish(due.len());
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
                        server: text_of(row, "hostUrl")?,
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
                    ci_status_at: row.try_get("ciStatusAt")?,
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
        let (pull_request_events, check_suite_events) = self
            .events_arrive(installation_id, &mut sweep.events_arrive)
            .await;
        let next_read_at = next_github_read_at(
            ci.as_ref().map(|ci| ci.conclusion),
            pull_request.ci_status.as_deref(),
            pull_request.ci_status_at,
            Utc::now(),
            pull_request_events,
            check_suite_events,
        );
        Ok(Outcome::Read(
            FixPullRequestRead {
                state: merge.state,
                merge_commit_sha: merge.merge_commit_sha,
                merged_at: merge.merged_at,
                ci,
                label,
            },
            next_read_at,
        ))
    }

    /// Whether `installation_id`'s pull request webhooks reach this server, and its check
    /// suite webhooks, asked once a run.
    async fn events_arrive(
        &self,
        installation_id: &str,
        known: &mut HashMap<String, (bool, bool)>,
    ) -> (bool, bool) {
        if let Some(arrive) = known.get(installation_id) {
            return *arrive;
        }
        let arrive = match self.deliveries.as_ref() {
            Some(deliveries) => (
                deliveries.has_pull_request(installation_id).await,
                deliveries.has_check_suite(installation_id).await,
            ),
            None => (false, false),
        };
        known.insert(installation_id.to_string(), arrive);
        arrive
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
                Err(error) => {
                    tracing::debug!(
                        "Could not read the CI of AI agent pull request {label}: {}",
                        error.message
                    );
                    sweep.note_silence(pull_request, &error);
                }
            }
        }
        match read {
            Ok(status) => Outcome::Read(
                FixPullRequestRead {
                    state: status.state,
                    merge_commit_sha: status.merge_commit_sha,
                    merged_at: status.merged_at,
                    ci: status.ci,
                    label,
                },
                Utc::now() + Duration::minutes(NEXT_RUN_READ_INTERVAL_MINUTES),
            ),
            Err(error) => {
                // One unreachable pull request must not stop the sweep.
                tracing::error!(
                    pull_request_id = %pull_request.id,
                    "Failed to sync state for AI agent pull request {label}: {}",
                    error.message
                );
                sweep.note_silence(pull_request, &error);
                Outcome::Failed
            }
        }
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
    fn a_pull_request_on_github_is_read_daily_where_its_webhooks_arrive() {
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default();
        let next_run = now + Duration::minutes(NEXT_RUN_READ_INTERVAL_MINUTES);
        let next_day = now + Duration::minutes(GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES);
        let pending = Some(FixPullRequestCiStatus::Pending);
        let green = Some(FixPullRequestCiStatus::Green);
        // No webhook arrives: every run, whatever its CI.
        assert_eq!(
            next_github_read_at(green, None, None, now, false, false),
            next_run
        );
        // They arrive: daily, and every run while its CI runs.
        assert_eq!(
            next_github_read_at(green, None, None, now, true, false),
            next_day
        );
        assert_eq!(
            next_github_read_at(None, None, None, now, true, false),
            next_day
        );
        assert_eq!(
            next_github_read_at(pending, None, None, now, true, false),
            next_run
        );
        // Its check suites arrive too: they say when its CI finishes.
        assert_eq!(
            next_github_read_at(pending, None, None, now, true, true),
            next_day
        );
        // CI seen running for six hours may never finish.
        let pending_text = FixPullRequestCiStatus::Pending.as_str();
        assert_eq!(
            next_github_read_at(
                pending,
                Some(pending_text),
                Some(now - Duration::hours(5)),
                now,
                true,
                false
            ),
            next_run
        );
        assert_eq!(
            next_github_read_at(
                pending,
                Some(pending_text),
                Some(now - Duration::hours(6)),
                now,
                true,
                false
            ),
            next_day
        );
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

#[cfg(test)]
#[path = "pull_request_sync_tests.rs"]
mod coverage_tests;
