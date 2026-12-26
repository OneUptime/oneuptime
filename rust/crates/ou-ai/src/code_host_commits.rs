//! A REPOSITORY'S HISTORY, READ FROM ITS HOST (Node's `CodeHostCommits`).
//!
//! What the commits OneUptime suspects are read from ([`crate::suspect_commits`]), and what a
//! fix checked in production reads a revert's range with: the commits from one commit to
//! another, one commit with its files and their diffs, a file's recent commits, and the pull
//! (or merge) requests a commit came from. Each host answers its own way:
//!
//! - GitHub, through the GitHub App installation the project is bound to, with a token that
//!   reads that one repository's contents, pull requests and metadata, minted at the first read
//!   ([`GitHubCommitReader`]);
//! - GitLab, Forgejo and Gitea, through the repository's connection, each answer settled on it -
//!   a refused token marks the connection refused ([`ConnectionCommitReader`]).
//!
//! A plain Git server has no API to read commits from: no reader is opened for one. Nothing
//! here writes to the repository.

use std::sync::Arc;

use async_trait::async_trait;
use ou_code_host::allowance::{
    is_code_repository_allowed, CodeRepositoryAllowance, EVERY_CODE_REPOSITORY,
};
use ou_code_host::github::app::commits::CommitHistory;
use ou_code_host::github::app::{GitHubApp, GitHubAppError};
use ou_code_host::github::binding::bound_installation_id;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::CodeHostHttpError;
use ou_code_host::hosts::types::{
    CodeHostChangedFile, CodeHostCommitFile, CodeHostCommitRange, CodeHostCommitSummary,
    CodeHostPullRequestSummary,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_task::access::{select_of, table, text_at};
use crate::suspect_commits::{
    ChangedFile, CommitFile, CommitRange, CommitReadError, CommitReader, CommitSummary,
    PullRequestSummary,
};

/// A commit as the suspects are read from it.
fn summary_of(commit: CodeHostCommitSummary) -> CommitSummary {
    CommitSummary {
        sha: commit.sha,
        message: commit.message,
        author_name: commit.author_name,
        author_login: commit.author_login,
        date: commit.date,
        pull_request_numbers: commit.pull_request_numbers,
    }
}

fn file_of(file: CodeHostCommitFile) -> CommitFile {
    CommitFile {
        path: file.path,
        status: file.status,
    }
}

fn range_of(range: CodeHostCommitRange) -> CommitRange {
    CommitRange {
        commits: range.commits.into_iter().map(summary_of).collect(),
        files: range.files.into_iter().map(file_of).collect(),
    }
}

fn pull_request_of(pull_request: CodeHostPullRequestSummary) -> PullRequestSummary {
    PullRequestSummary {
        number: pull_request.number,
        title: pull_request.title,
        author_login: pull_request.author_login,
        url: pull_request.url,
    }
}

fn changed_file_of(file: CodeHostChangedFile) -> ChangedFile {
    ChangedFile {
        filename: file.filename,
        previous_filename: file.previous_filename,
        status: file.status,
        patch: file.patch,
    }
}

/// GitHub's failure, as the suspects' reads treat it: an installation that is gone asks
/// nothing more of GitHub.
fn github_error(error: GitHubAppError) -> CommitReadError {
    match error {
        GitHubAppError::InstallationNotFound => {
            CommitReadError::CredentialsRefused(error.to_string())
        }
        other => CommitReadError::Failed(other.to_string()),
    }
}

/// A Git server's failure: a refused token asks nothing more of it.
fn host_error(error: CodeHostHttpError) -> CommitReadError {
    if error.is_credential_refusal() {
        CommitReadError::CredentialsRefused(error.message)
    } else {
        CommitReadError::Failed(error.message)
    }
}

/// A repository's history with everything its host answers of it (Node's
/// `CodeHostCommitReader`): how a range compares and how many commits it holds, each file's
/// lines added and removed where the host counts them, and when a pull request was merged -
/// what `get_change_details` lists.
#[async_trait]
pub trait CodeHostCommitReader: Send + Sync {
    /// `compare`: the commits from `base` to `head` and the files they changed.
    async fn compare_range(
        &self,
        base: &str,
        head: &str,
    ) -> Result<CodeHostCommitRange, CommitReadError>;

    /// `getCommit`: one commit, and the files it changed.
    async fn commit_and_files(
        &self,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostCommitFile>), CommitReadError>;

    /// `listPullRequestsForCommit`: the pull (or merge) requests a commit came from.
    async fn pull_requests_for_commit(
        &self,
        sha: &str,
    ) -> Result<Vec<CodeHostPullRequestSummary>, CommitReadError>;
}

/// A GitHub repository's history, through the App's installation (`CodeHostCommits.gitHub`).
#[derive(Debug)]
pub struct GitHubCommitReader {
    history: CommitHistory,
}

impl GitHubCommitReader {
    /// The history of `organization_name/repository_name`, read through `installation_id` of
    /// `app`. Nothing is asked of GitHub until the first read.
    pub fn new(
        app: Arc<GitHubApp>,
        installation_id: &str,
        organization_name: &str,
        repository_name: &str,
    ) -> Self {
        Self {
            history: CommitHistory::new(app, installation_id, organization_name, repository_name),
        }
    }
}

#[async_trait]
impl CommitReader for GitHubCommitReader {
    async fn compare(&self, base: &str, head: &str) -> Result<CommitRange, CommitReadError> {
        self.history
            .compare(base, head)
            .await
            .map(range_of)
            .map_err(github_error)
    }

    async fn commit(&self, sha: &str) -> Result<(CommitSummary, Vec<CommitFile>), CommitReadError> {
        let (commit, files) = self.history.commit(sha).await.map_err(github_error)?;
        Ok((summary_of(commit), files.into_iter().map(file_of).collect()))
    }

    async fn pull_requests_of_commit(
        &self,
        sha: &str,
    ) -> Result<Vec<PullRequestSummary>, CommitReadError> {
        let pull_requests = self
            .history
            .pull_requests_of_commit(sha)
            .await
            .map_err(github_error)?;
        Ok(pull_requests.into_iter().map(pull_request_of).collect())
    }

    fn lists_commits_of_file(&self) -> bool {
        true
    }

    async fn commits_of_file(
        &self,
        file_path: &str,
        reference: Option<&str>,
        limit: usize,
    ) -> Result<Vec<CommitSummary>, CommitReadError> {
        let commits = self
            .history
            .commits_of_file(file_path, reference, Some(limit))
            .await
            .map_err(github_error)?;
        Ok(commits.into_iter().map(summary_of).collect())
    }

    fn reads_patches(&self) -> bool {
        true
    }

    async fn commit_with_patches(
        &self,
        sha: &str,
    ) -> Result<(CommitSummary, Vec<ChangedFile>), CommitReadError> {
        let (commit, files) = self
            .history
            .commit_with_patches(sha)
            .await
            .map_err(github_error)?;
        Ok((
            summary_of(commit),
            files.into_iter().map(changed_file_of).collect(),
        ))
    }
}

#[async_trait]
impl CodeHostCommitReader for GitHubCommitReader {
    async fn compare_range(
        &self,
        base: &str,
        head: &str,
    ) -> Result<CodeHostCommitRange, CommitReadError> {
        self.history.compare(base, head).await.map_err(github_error)
    }

    async fn commit_and_files(
        &self,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostCommitFile>), CommitReadError> {
        self.history.commit(sha).await.map_err(github_error)
    }

    async fn pull_requests_for_commit(
        &self,
        sha: &str,
    ) -> Result<Vec<CodeHostPullRequestSummary>, CommitReadError> {
        self.history
            .pull_requests_of_commit(sha)
            .await
            .map_err(github_error)
    }
}

/// A GitLab project's, or a Forgejo or Gitea repository's, history through its connection
/// (`CodeHostCommits.gitLab`, `.forgejo`): one read at a time, each answer settled on the
/// connection.
#[derive(Debug)]
pub struct ConnectionCommitReader {
    api: Arc<Mutex<CodeHostConnectionApi>>,
    provider: CodeRepositoryType,
}

impl ConnectionCommitReader {
    /// The history `api`'s repository holds.
    pub fn new(api: CodeHostConnectionApi) -> Self {
        Self {
            provider: api.kind,
            api: Arc::new(Mutex::new(api)),
        }
    }

    /// The history of `api`'s repository on `provider`, read through a connection another
    /// reader of the repository shares - a production review's host - one read at a time.
    pub fn shared(api: Arc<Mutex<CodeHostConnectionApi>>, provider: CodeRepositoryType) -> Self {
        Self { api, provider }
    }

    /// The repository's host: GitLab or Forgejo (which reads Gitea too).
    pub fn provider(&self) -> CodeRepositoryType {
        self.provider
    }
}

#[async_trait]
impl CommitReader for ConnectionCommitReader {
    async fn compare(&self, base: &str, head: &str) -> Result<CommitRange, CommitReadError> {
        let mut api = self.api.lock().await;
        api.compare_commits(base, head)
            .await
            .map(range_of)
            .map_err(host_error)
    }

    async fn commit(&self, sha: &str) -> Result<(CommitSummary, Vec<CommitFile>), CommitReadError> {
        let mut api = self.api.lock().await;
        let (commit, files) = api.commit(sha).await.map_err(host_error)?;
        Ok((summary_of(commit), files.into_iter().map(file_of).collect()))
    }

    async fn pull_requests_of_commit(
        &self,
        sha: &str,
    ) -> Result<Vec<PullRequestSummary>, CommitReadError> {
        let mut api = self.api.lock().await;
        let pull_requests = api.pull_requests_of_commit(sha).await.map_err(host_error)?;
        Ok(pull_requests.into_iter().map(pull_request_of).collect())
    }

    fn lists_commits_of_file(&self) -> bool {
        true
    }

    async fn commits_of_file(
        &self,
        file_path: &str,
        reference: Option<&str>,
        limit: usize,
    ) -> Result<Vec<CommitSummary>, CommitReadError> {
        let mut api = self.api.lock().await;
        let commits = api
            .commits_of_file(file_path, reference, Some(limit))
            .await
            .map_err(host_error)?;
        Ok(commits.into_iter().map(summary_of).collect())
    }

    fn reads_patches(&self) -> bool {
        true
    }

    async fn commit_with_patches(
        &self,
        sha: &str,
    ) -> Result<(CommitSummary, Vec<ChangedFile>), CommitReadError> {
        let mut api = self.api.lock().await;
        let (commit, files) = api.commit_with_patches(sha).await.map_err(host_error)?;
        Ok((
            summary_of(commit),
            files.into_iter().map(changed_file_of).collect(),
        ))
    }
}

#[async_trait]
impl CodeHostCommitReader for ConnectionCommitReader {
    async fn compare_range(
        &self,
        base: &str,
        head: &str,
    ) -> Result<CodeHostCommitRange, CommitReadError> {
        let mut api = self.api.lock().await;
        api.compare_commits(base, head).await.map_err(host_error)
    }

    async fn commit_and_files(
        &self,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostCommitFile>), CommitReadError> {
        let mut api = self.api.lock().await;
        api.commit(sha).await.map_err(host_error)
    }

    async fn pull_requests_for_commit(
        &self,
        sha: &str,
    ) -> Result<Vec<CodeHostPullRequestSummary>, CommitReadError> {
        let mut api = self.api.lock().await;
        api.pull_requests_of_commit(sha).await.map_err(host_error)
    }
}

/// What of a repository its history is reached with (`CODE_HOST_REPOSITORY_SELECT`, with the
/// GitHub App installation it was connected through).
const REPOSITORY_COLUMNS: [&str; 5] = [
    "_id",
    "repositoryHostedAt",
    "organizationName",
    "repositoryName",
    "gitHubAppInstallationId",
];

/// A repository, as its history is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RepositoryRow {
    provider: CodeRepositoryType,
    organization_name: Option<String>,
    repository_name: Option<String>,
    github_app_installation_id: Option<String>,
}

/// What repositories' histories are opened with: GitHub's through the OneUptime GitHub App,
/// every other's through its connection (Node's `CodeHostCommits.open*`).
#[derive(Clone)]
pub struct CodeHostCommits {
    db: Arc<PgService>,
    github_app: Option<Arc<GitHubApp>>,
    code_hosts: Option<CodeHosts>,
    /// The repositories whose histories are opened.
    allowance: CodeRepositoryAllowance,
}

impl std::fmt::Debug for CodeHostCommits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeHostCommits")
            .field("reads_github", &self.github_app.is_some())
            .field("reads_connections", &self.code_hosts.is_some())
            .finish_non_exhaustive()
    }
}

impl CodeHostCommits {
    /// Opens the repositories of `db`, reaching no host until told how.
    pub fn new(db: Arc<PgService>) -> Self {
        Self {
            db,
            github_app: None,
            code_hosts: None,
            allowance: EVERY_CODE_REPOSITORY,
        }
    }

    /// The same for a run whose AI rules allow `allowance`: a change's commits are read, and
    /// its repository named, only where it is one of them.
    #[must_use]
    pub(crate) fn held_to(&self, allowance: CodeRepositoryAllowance) -> Self {
        Self {
            allowance,
            ..self.clone()
        }
    }

    /// Whether a change's commits may be read from the repository `id`.
    pub(crate) fn may_read(&self, id: Uuid) -> bool {
        is_code_repository_allowed(Some(&self.allowance), Some(&json!(id.to_string())))
    }

    /// Reads GitHub's repositories through the GitHub App `app`.
    #[must_use]
    pub fn with_github_app(mut self, app: Arc<GitHubApp>) -> Self {
        self.github_app = Some(app);
        self
    }

    /// Reads GitLab's, Forgejo's and Gitea's repositories through their connections.
    #[must_use]
    pub fn with_code_hosts(mut self, code_hosts: CodeHosts) -> Self {
        self.code_hosts = Some(code_hosts);
        self
    }

    /// Returns the `PgService` configured with this deployment's encryption secret so
    /// [`crate::change_code::ChangeCodeLookup`] can decrypt `CodeRepositoryConnection` records
    /// while still evaluating queries under the caller's `InteractionProps`.
    pub fn db(&self) -> &Arc<PgService> {
        &self.db
    }

    /// The repository `repository_id` of `project_id`, read as OneUptime itself.
    async fn repository(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<Option<RepositoryRow>, DbError> {
        let found = self
            .db
            .find_by(
                table("CodeRepository")?,
                Map::from_iter([
                    ("_id".to_string(), json!(repository_id.to_string())),
                    ("projectId".to_string(), json!(project_id.to_string())),
                ]),
                Some(&select_of(&REPOSITORY_COLUMNS)),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found.rows.first().map(|row| RepositoryRow {
            provider: CodeRepositoryType::read(text_at(row, "repositoryHostedAt").as_deref()),
            organization_name: text_at(row, "organizationName"),
            repository_name: text_at(row, "repositoryName"),
            github_app_installation_id: text_at(row, "gitHubAppInstallationId"),
        }))
    }

    /// The history of the GitHub repository `organization_name/repository_name`, through
    /// `installation_id` (`CodeHostCommits.gitHub`) - none on a server without the GitHub App.
    /// The caller has proved the installation is the project's.
    pub fn github_reader(
        &self,
        installation_id: &str,
        organization_name: &str,
        repository_name: &str,
    ) -> Option<GitHubCommitReader> {
        self.github_app.as_ref().map(|app| {
            GitHubCommitReader::new(
                Arc::clone(app),
                installation_id,
                organization_name,
                repository_name,
            )
        })
    }

    /// The history of a GitLab, Forgejo or Gitea repository of the project, through its
    /// connection (`openForRepository`) - none for a GitHub or a plain Git repository, or
    /// while its connection is not usable.
    pub async fn open_for_repository(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<Option<ConnectionCommitReader>, DbError> {
        let Some(repository) = self.repository(project_id, repository_id).await? else {
            return Ok(None);
        };
        if !repository.provider.uses_access_token() {
            return Ok(None);
        }
        self.connection_reader(repository_id).await
    }

    async fn connection_reader(
        &self,
        repository_id: Uuid,
    ) -> Result<Option<ConnectionCommitReader>, DbError> {
        let Some(code_hosts) = &self.code_hosts else {
            return Ok(None);
        };
        let api = CodeHostConnectionApi::for_repository(
            Arc::clone(code_hosts.db()),
            Arc::clone(code_hosts.transport()),
            repository_id,
        )
        .await?;
        Ok(api
            .filter(|api| api.gitlab.is_some() || api.forgejo.is_some())
            .map(ConnectionCommitReader::new))
    }

    /// The history of any repository of the project whose host has an API for it
    /// (`openReaderForRepository`): a GitHub one through the installation the project is
    /// bound to - when the repository was connected through that installation - and the rest
    /// through their connections. None for a plain Git repository, or one OneUptime does not
    /// reach now.
    pub async fn open_reader_for_repository(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<Option<Box<dyn CommitReader>>, DbError> {
        let Some(repository) = self.repository(project_id, repository_id).await? else {
            return Ok(None);
        };
        match repository.provider {
            CodeRepositoryType::GitHub => {
                let Some(app) = &self.github_app else {
                    return Ok(None);
                };
                let Some(bound) = bound_installation_id(&self.db, project_id).await? else {
                    return Ok(None);
                };
                let reader = match (
                    repository.github_app_installation_id.as_deref(),
                    repository.organization_name.as_deref(),
                    repository.repository_name.as_deref(),
                ) {
                    (Some(installation), Some(owner), Some(name)) if installation == bound => {
                        GitHubCommitReader::new(Arc::clone(app), &bound, owner, name)
                    }
                    _ => return Ok(None),
                };
                Ok(Some(Box::new(reader)))
            }
            CodeRepositoryType::GitLab | CodeRepositoryType::Forgejo => Ok(self
                .connection_reader(repository_id)
                .await?
                .map(|reader| Box::new(reader) as Box<dyn CommitReader>)),
            CodeRepositoryType::Git => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "code_host_commits_tests.rs"]
mod coverage_tests;
